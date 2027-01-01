//! SQLite index over the transcripts of Claude Code and the conversations of the other tools. It is a cache: it can be deleted at any time, and
//! a session leaves it when neither Claude Code nor the archive has the transcript.

use crate::archive::{self, Archive};
use crate::tool::{Tool, Tools};
use crate::transcript::{self, Role, Settings, Tokens, Usage};
use crate::usage::Used;
use anyhow::{Context, Result};
use chrono::{Local, NaiveDate, TimeZone};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params, params_from_iter};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::num::NonZero;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// The files of Codex.
#[path = "rollout.rs"]
mod rollout;
/// The sessions of OpenCode, which come from its server.
#[path = "index_told.rs"]
mod told;

const SCHEMA_VERSION: i64 = 4;
/// Most messages loaded into the preview at once.
pub const PREVIEW_LIMIT: i64 = 1500;

/// How many messages, or about how much text, are added to the index at once.
const BATCH: usize = 250;
const BATCH_BYTES: usize = 1 << 20;

/// Most transcripts compressed at once. The disk would not keep up with more.
const MOST_SAVERS: usize = 8;

pub struct Index {
    db: Connection,
    /// Where the index is kept.
    pub folder: PathBuf,
    projects: PathBuf,
    archive: Option<Archive>,
    /// The other tools with a history.
    tools: Option<Tools>,
    /// What keeps the sessions of tools that are not installed out of each answer, in SQL.
    shown: String,
    told: told::Told,
    searched: Last<String, Vec<Session>>,
    counted: Last<String, HashMap<i64, usize>>,
    matched: Last<(i64, String), Vec<i64>>,
}

/// The last answer to a question about the index. The interface asks the same again and again,
/// and a short word takes a while to look for in a long history.
struct Last<Q, A>(RefCell<Option<(Stamp, Q, A)>>);

impl<Q: PartialEq, A: Clone> Last<Q, A> {
    /// Finds the answer, unless the question and the index are still the same.
    fn get(&self, index: &Index, question: Q, find: impl FnOnce() -> Result<A>) -> Result<A> {
        // Asked before finding, so that what comes in between is found next time.
        let now = index.stamp()?;
        if let Some((stamp, asked, answer)) = &*self.0.borrow()
            && (*stamp, asked) == (now, &question)
        {
            return Ok(answer.clone());
        }
        let answer = find()?;
        *self.0.borrow_mut() = Some((now, question, answer.clone()));
        Ok(answer)
    }
}

impl<Q, A> Default for Last<Q, A> {
    fn default() -> Self {
        Last(RefCell::new(None))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub row: i64,
    pub id: String,
    pub cwd: String,
    pub branch: String,
    pub title: String,
    pub updated_at: i64,
    pub tool: Tool,
}

impl Session {
    /// Where to continue it: in its folder, or in the project when its worktree was removed.
    pub fn folder(&self) -> &str {
        let project = crate::transcript::without_worktree(&self.cwd);
        if !Path::new(&self.cwd).is_dir() && Path::new(project).is_dir() { project } else { &self.cwd }
    }
}

/// Differs after the index changed, by this connection or by another one.
pub type Stamp = (i64, u64);

#[derive(Debug, Clone)]
pub struct Message {
    pub id: i64,
    pub role: Role,
    pub text: String,
    /// The tool of the conversation, which has a name of its own in it.
    pub tool: Tool,
}

impl Message {
    /// Whether it is a call of this tool, whose name comes first in the text.
    pub fn is_call_of(&self, tool: &str) -> bool {
        self.role == Role::Tool && self.text.split_whitespace().next() == Some(tool)
    }
}

/// A session that `Index::find` returned.
pub struct Found {
    pub session: Session,
    /// The best matching parts: message id, who wrote it, and the text around the match.
    pub excerpts: Vec<(i64, Role, String)>,
}

/// Where the indexes are kept, and where the answering agent runs.
pub fn default_folder() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("dogwatch"))
}

pub fn default_path(projects: &Path) -> Result<PathBuf> {
    let mut h = DefaultHasher::new();
    projects.hash(&mut h);
    let dir = default_folder().context("no cache directory for this user")?;
    Ok(dir.join(format!("{:016x}.db", h.finish())))
}

impl Index {
    pub fn open(path: &Path, projects: &Path) -> Result<Index> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
        }
        archive::create_private(path).with_context(|| format!("could not create {}", path.display()))?;
        let mut db = Connection::open(path)
            .with_context(|| format!("could not open the index at {}", path.display()))?;
        db.busy_timeout(Duration::from_secs(10))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;

        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            tx.execute_batch(
                "DROP TABLE IF EXISTS fts; DROP TABLE IF EXISTS messages; DROP TABLE IF EXISTS sessions;
                 DROP TABLE IF EXISTS usage; DROP TABLE IF EXISTS agent_files;
                 CREATE TABLE sessions(
                   row INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, id TEXT NOT NULL,
                   cwd TEXT NOT NULL DEFAULT '', branch TEXT NOT NULL DEFAULT '',
                   title TEXT NOT NULL DEFAULT '', prompt TEXT NOT NULL DEFAULT '',
                   model TEXT, effort TEXT, mode TEXT,
                   updated_at INTEGER NOT NULL DEFAULT 0, offset INTEGER NOT NULL DEFAULT 0,
                   tool TEXT NOT NULL DEFAULT 'claude', mark TEXT NOT NULL DEFAULT '');
                 CREATE INDEX sessions_id ON sessions(id);
                 CREATE TABLE messages(
                   id INTEGER PRIMARY KEY, session INTEGER NOT NULL, role TEXT NOT NULL, text TEXT NOT NULL);
                 CREATE INDEX messages_session ON messages(session, id);
                 CREATE VIRTUAL TABLE fts USING fts5(
                   text, content='messages', content_rowid='id', tokenize='unicode61 remove_diacritics 2');
                 CREATE TABLE usage(
                   id TEXT NOT NULL, session INTEGER NOT NULL, at INTEGER NOT NULL, model TEXT NOT NULL,
                   subagent INTEGER NOT NULL, input INTEGER NOT NULL, output INTEGER NOT NULL,
                   cache_write INTEGER NOT NULL, cache_read INTEGER NOT NULL,
                   PRIMARY KEY (id, session)) WITHOUT ROWID;
                 CREATE INDEX usage_session ON usage(session);
                 CREATE TABLE agent_files(
                   path TEXT PRIMARY KEY, session INTEGER NOT NULL, offset INTEGER NOT NULL);
                 CREATE INDEX agent_files_session ON agent_files(session);
                 CREATE TRIGGER messages_added AFTER INSERT ON messages BEGIN
                   INSERT INTO fts(rowid, text) VALUES (new.id, new.text); END;
                 CREATE TRIGGER messages_removed AFTER DELETE ON messages BEGIN
                   INSERT INTO fts(fts, rowid, text) VALUES ('delete', old.id, old.text); END;",
            )?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        tx.commit()?;
        let folder = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        Ok(Index {
            db,
            folder,
            projects: projects.to_path_buf(),
            archive: None,
            tools: None,
            shown: "1".into(),
            told: told::Told::default(),
            searched: Last::default(),
            counted: Last::default(),
            matched: Last::default(),
        })
    }

    pub fn with_archive(self, archive: Archive) -> Index {
        Index { archive: Some(archive), ..self }
    }

    /// Reads the history of the other tools too.
    pub fn with_tools(self, tools: Tools) -> Index {
        Index { tools: Some(tools), ..self }
    }

    /// Leaves out the sessions of all other tools. They stay in the index, for when it is used
    /// with those again.
    pub fn only(self, tools: &[Tool]) -> Index {
        let names: Vec<String> = tools.iter().map(|t| format!("'{}'", t.id())).collect();
        Index { shown: format!("sessions.tool IN ({})", names.join(", ")), ..self }
    }

    /// Brings the index up to date, reading only what was appended since last time.
    /// Returns whether anything changed.
    pub fn refresh(&mut self) -> Result<bool> {
        self.refresh_with(|_, _| {})
    }

    /// Like `refresh`, and reports how many sessions it has read, and of how many.
    pub fn refresh_with(&mut self, on_read: impl Fn(usize, usize)) -> Result<bool> {
        // Subagent transcripts sit deeper, and only their tokens are read.
        let files = files(&self.projects, "jsonl")?;
        let archived = self.archive.as_ref().map_or(Ok(Vec::new()), Archive::list)?;
        let mut present: HashSet<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let archived: Vec<PathBuf> =
            archived.into_iter().filter(|p| present.insert(p.to_string_lossy().into_owned())).collect();
        let rollouts = self.rollouts();
        present.extend(rollouts.iter().map(|(p, _)| p.to_string_lossy().into_owned()));
        let total = files.len() + archived.len() + rollouts.len();
        let mut changed = false;
        for (done, path) in files.iter().enumerate() {
            on_read(done, total);
            changed |= readable(self.update(path, Tool::Claude))?;
            for agent in subagents(path) {
                changed |= readable(self.update_subagent(path, &agent, Tool::Claude))?;
            }
        }
        for (done, path) in archived.iter().enumerate() {
            on_read(files.len() + done, total);
            changed |= readable(self.update_archived(path))?;
        }
        let before = files.len() + archived.len();
        for (done, (path, parent)) in rollouts.iter().enumerate() {
            on_read(before + done, total);
            changed |= readable(match parent {
                None => self.update(path, Tool::Codex),
                Some(parent) => self.update_subagent(parent, path, Tool::Codex),
            })?;
        }
        changed |= self.refresh_told()?;
        let known: Vec<(i64, String)> = {
            // OpenCode has no files, and says by itself what it no longer has.
            let mut q = self.db.prepare("SELECT row, path FROM sessions WHERE tool <> 'opencode'")?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
        };
        for (row, path) in known {
            if !present.contains(&path) {
                self.forget(row)?;
                changed = true;
            }
        }
        Ok(changed)
    }

    fn forget(&mut self, row: i64) -> Result<()> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM messages WHERE session = ?", [row])?;
        tx.execute("DELETE FROM usage WHERE session = ?", [row])?;
        tx.execute("DELETE FROM agent_files WHERE session = ?", [row])?;
        tx.execute("DELETE FROM sessions WHERE row = ?", [row])?;
        Ok(tx.commit()?)
    }

    /// Saves transcripts to the archive, if it is on. One that cannot be saved does not
    /// stop the others, and the first problem is returned.
    pub fn save_transcripts(&self) -> Result<()> {
        // One at a time, because this runs in the background of the interface.
        self.save_on(1, |_, _| {})
    }

    /// Like `save_transcripts`, for somebody who waits for it: saves several at once, and
    /// reports how many are done, and of how many.
    pub fn save_transcripts_with(&self, on_saved: impl Fn(usize, usize) + Sync) -> Result<()> {
        let processors = thread::available_parallelism().map_or(1, NonZero::get);
        self.save_on(processors.min(MOST_SAVERS), on_saved)
    }

    fn save_on(&self, threads: usize, on_saved: impl Fn(usize, usize) + Sync) -> Result<()> {
        let Some(archive) = self.archive.as_ref().filter(|a| a.is_on()) else { return Ok(()) };
        let files = files(&self.projects, "jsonl")?;
        let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let problem = Mutex::new(None);
        let save = || {
            while let Some(path) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                // Somebody can turn it off in the meantime, and delete what it holds.
                if !archive.is_on() {
                    break;
                }
                // Claude Code may delete one while they are being saved.
                if let Err(e) = archive.save(path)
                    && path.exists()
                {
                    problem.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(e);
                }
                on_saved(done.fetch_add(1, Ordering::Relaxed) + 1, files.len());
            }
        };
        thread::scope(|scope| {
            for _ in 1..threads.min(files.len()) {
                scope.spawn(save);
            }
            save();
        });
        problem.into_inner().unwrap_or_else(PoisonError::into_inner).map_or(Ok(()), Err)
    }

    /// `None` without an archive, or when its folder cannot be read.
    pub fn archive_summary(&self) -> Option<archive::Summary> {
        self.archive.as_ref()?.summary().ok()
    }

    /// Whether only the archive still has this session.
    pub fn is_archived(&self, session: i64) -> Result<bool> {
        Ok(self.tool(session)? == Tool::Claude && !self.transcript(session)?.exists())
    }

    /// Makes sure that Claude Code has the transcript of a session that it is to resume.
    pub fn restore(&self, session: i64) -> Result<()> {
        match &self.archive {
            _ if self.tool(session)? != Tool::Claude => Ok(()),
            Some(archive) => archive.restore(&self.transcript(session)?),
            None => Ok(()),
        }
    }

    fn tool(&self, session: i64) -> Result<Tool> {
        let sql = "SELECT tool FROM sessions WHERE row = ?";
        let tool: String = self.db.query_row(sql, [session], |r| r.get(0))?;
        Ok(Tool::parse(&tool))
    }

    fn update(&mut self, path: &Path, tool: Tool) -> Result<bool> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len() as i64;
        if stored(&self.db, path)?.is_some_and(|(_, offset)| offset == size) {
            return Ok(false);
        }
        self.read(path, tool, size, |offset| {
            file.seek(SeekFrom::Start(offset))?;
            Ok(file)
        })
    }

    /// An archived transcript no longer changes, so it is only read into a new index.
    fn update_archived(&mut self, path: &Path) -> Result<bool> {
        if stored(&self.db, path)?.is_some() {
            return Ok(false);
        }
        let Some(archive) = &self.archive else { return Ok(false) };
        let mut copy = archive.read(path)?;
        self.read(path, Tool::Claude, i64::MAX, |offset| {
            io::copy(&mut copy.by_ref().take(offset), &mut io::sink())?;
            Ok(copy)
        })
    }

    /// Adds what a transcript holds after the part that is already in the index.
    fn read<R: Read>(
        &mut self,
        path: &Path,
        tool: Tool,
        size: i64,
        from: impl FnOnce(u64) -> io::Result<R>,
    ) -> Result<bool> {
        let key = path.to_string_lossy();

        // Read the offset again under the write lock: another dogwatch may be indexing.
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (row, mut offset) = match stored(&tx, path)? {
            Some(found) => found,
            None => {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                let id = if tool == Tool::Codex { rollout::id(&name) } else { &name };
                let sql = "INSERT INTO sessions(path, id, tool) VALUES (?, ?, ?)";
                tx.execute(sql, params![key, id, tool.id()])?;
                (tx.last_insert_rowid(), 0)
            }
        };
        if offset > size {
            // The file was rewritten, so start over.
            tx.execute("DELETE FROM messages WHERE session = ?", [row])?;
            tx.execute("DELETE FROM usage WHERE session = ? AND subagent = 0", [row])?;
            tx.execute(
                "UPDATE sessions SET cwd='', branch='', title='', prompt='', model=NULL, effort=NULL, mode=NULL,
                 updated_at=0 WHERE row = ?",
                [row],
            )?;
            offset = 0;
        }

        let folder = path.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
        let start = offset;
        let mut reader = BufReader::new(from(offset as u64)?);
        let mut line = Vec::new();
        let mut facts = Facts::read(&tx, row)?;
        let parse = parser(tool);
        let (mut waiting, mut waiting_bytes) = (Vec::new(), 0);
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            // A line without its newline is still being written. Take it next time.
            if n == 0 || line.last() != Some(&b'\n') {
                break;
            }
            offset += n as i64;
            let Some(mut entry) = parse(&text_of(&line)) else { continue };
            if let Some(cwd) = entry.cwd {
                // `claude --resume` looks the session up by the folder it was started in,
                // so prefer the directory that this transcript's folder is named after.
                // The files of Codex are in folders by day, and it goes on where it was last.
                let named = tool == Tool::Codex || folder_name(&cwd) == folder;
                if facts.cwd.is_empty() || facts.cwd != cwd && named {
                    facts.cwd = cwd;
                }
            }
            facts.branch = entry.branch.unwrap_or(facts.branch);
            facts.title = entry.title.unwrap_or(facts.title);
            let Settings { model, effort, mode } = entry.settings;
            facts.settings.model = model.or(facts.settings.model);
            facts.settings.effort = effort.or(facts.settings.effort);
            facts.settings.mode = mode.or(facts.settings.mode);
            facts.updated_at = facts.updated_at.max(entry.at.unwrap_or(0));
            if let Some(usage) = &mut entry.usage {
                if usage.model.is_empty() {
                    usage.model = facts.settings.model.clone().unwrap_or_default();
                }
                add_usage(&tx, row, entry.at, usage, false)?;
            }
            for (role, text) in entry.messages {
                if role == Role::User && facts.prompt.is_empty() {
                    let prompt: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    facts.prompt = prompt.chars().take(200).collect();
                }
                waiting_bytes += text.len();
                waiting.push((role, text));
            }
            if waiting.len() >= BATCH || waiting_bytes > BATCH_BYTES {
                add_messages(&tx, row, &waiting)?;
                waiting.clear();
                waiting_bytes = 0;
            }
        }
        add_messages(&tx, row, &waiting)?;
        facts.write(&tx, row, offset)?;
        tx.commit()?;
        Ok(offset != start)
    }

    /// Adds the tokens of a subagent to the session that started it.
    fn update_subagent(&mut self, session: &Path, path: &Path, tool: Tool) -> Result<bool> {
        let key = path.to_string_lossy().into_owned();
        let mut file = File::open(path)?;
        let size = file.metadata()?.len() as i64;
        let stored = |db: &Connection| {
            db.query_row("SELECT offset FROM agent_files WHERE path = ?", [&key], |r| r.get::<_, i64>(0))
                .optional()
        };
        if stored(&self.db)? == Some(size) {
            return Ok(false);
        }
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sql = "SELECT row FROM sessions WHERE path = ?";
        let row = tx.query_row(sql, [session.to_string_lossy()], |r| r.get::<_, i64>(0)).optional()?;
        // It can have been deleted without its subagents.
        let Some(row) = row else { return Ok(false) };
        // Reading a rewritten file again is harmless: each answer is stored once.
        let start = stored(&tx)?.filter(|offset| *offset <= size).unwrap_or(0);
        let mut offset = start;
        file.seek(SeekFrom::Start(offset as u64))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            if n == 0 || line.last() != Some(&b'\n') {
                break;
            }
            offset += n as i64;
            let entry = parser(tool)(&text_of(&line)).unwrap_or_default();
            if let Some(usage) = &entry.usage {
                add_usage(&tx, row, entry.at, usage, true)?;
            }
        }
        tx.execute("INSERT OR REPLACE INTO agent_files VALUES (?, ?, ?)", params![key, row, offset])?;
        tx.commit()?;
        Ok(offset != start)
    }

    /// Tokens per session, day, model, and whether a subagent used them. An answer that was
    /// copied into a fork counts only for the session that was indexed first.
    pub fn usage(&self) -> Result<Vec<Used>> {
        const QUARTER: i64 = 15 * 60 * 1000;
        // Adding up here is much faster than in SQL, where finding the day of each row and looking
        // for its copies take most of the time. In this order, copies follow each other.
        let shown = match self.shown.as_str() {
            "1" => String::new(),
            shown => format!("WHERE session IN (SELECT row FROM sessions WHERE {shown})"),
        };
        let mut q = self.db.prepare_cached(&format!(
            "SELECT id, session, at, model, subagent, input, output, cache_write, cache_read
             FROM usage {shown} ORDER BY id, session",
        ))?;
        let mut rows = q.query([])?;
        let mut last = Vec::new();
        // No time zone changes its day within a quarter of an hour.
        let mut days: HashMap<i64, NaiveDate> = HashMap::new();
        let mut models: Vec<String> = Vec::new();
        let mut sums: BTreeMap<(i64, NaiveDate, usize, bool), Tokens> = BTreeMap::new();
        while let Some(r) = rows.next()? {
            let id = r.get_ref(0)?.as_bytes()?;
            if id == last {
                continue;
            }
            last.clear();
            last.extend_from_slice(id);
            let quarter = r.get::<_, i64>(2)?.div_euclid(QUARTER);
            let day = *days.entry(quarter).or_insert_with(|| {
                let at = Local.timestamp_millis_opt(quarter * QUARTER).single();
                at.map(|at| at.date_naive()).unwrap_or_default()
            });
            let name = r.get_ref(3)?.as_str()?;
            let model = models.iter().position(|m| m == name).unwrap_or_else(|| {
                models.push(name.into());
                models.len() - 1
            });
            *sums.entry((r.get(1)?, day, model, r.get(4)?)).or_default() +=
                Tokens { input: r.get(5)?, output: r.get(6)?, cache_write: r.get(7)?, cache_read: r.get(8)? };
        }
        let used = |((session, day, model, subagent), tokens)| {
            let model: &String = &models[model];
            Used { session, day, model: model.clone(), subagent, tokens }
        };
        Ok(sums.into_iter().map(used).collect())
    }

    /// Every session, also those without a conversation to show.
    pub fn sessions(&self) -> Result<Vec<Session>> {
        let mut q = self.db.prepare_cached(&format!(
            "SELECT row, id, cwd, branch, CASE WHEN title <> '' THEN title ELSE prompt END, updated_at, tool
             FROM sessions WHERE {}",
            self.shown
        ))?;
        let rows = q.query_map([], session_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Sessions where every word of the query appears somewhere, newest first.
    pub fn search(&self, query: &str) -> Result<Vec<Session>> {
        self.searched.get(self, query.into(), || self.find_sessions(query))
    }

    fn find_sessions(&self, query: &str) -> Result<Vec<Session>> {
        let mut sql = format!(
            "SELECT row, id, cwd, branch, CASE WHEN title <> '' THEN title ELSE prompt END, updated_at, tool
             FROM sessions WHERE {} AND EXISTS (SELECT 1 FROM messages WHERE session = sessions.row)",
            self.shown
        );
        let mut args = Vec::new();
        for term in terms(query) {
            sql.push_str(
                " AND (instr(lower(title || ' ' || cwd || ' ' || branch), lower(?)) > 0
                   OR row IN (SELECT session FROM messages
                              WHERE id IN (SELECT rowid FROM fts WHERE fts MATCH ?)))",
            );
            args.push(term.to_string());
            args.push(fts_prefix(term));
        }
        sql.push_str(" ORDER BY updated_at DESC, row DESC");
        let mut q = self.db.prepare_cached(&sql)?;
        let rows = q.query_map(params_from_iter(args), session_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Sessions that contain any of the words, best first: rare words count for more, and
    /// newer sessions win a tie. Looser than `search`, for a caller that guesses words.
    pub fn find(&self, query: &str, project: &str, active: Range<i64>, limit: usize) -> Result<Vec<Found>> {
        let mut sessions = self.search("")?;
        let total = sessions.len() as f64;
        sessions.retain(|s| {
            active.contains(&s.updated_at) && s.cwd.to_lowercase().contains(&project.to_lowercase())
        });
        let mut scores: HashMap<i64, f64> = HashMap::new();
        let mut weighted = Vec::new();
        for term in terms(query) {
            let with_term = self.search(term)?;
            let weight = (1.0 + total / with_term.len().max(1) as f64).ln();
            weighted.push((weight, fts_prefix(term)));
            for s in with_term {
                *scores.entry(s.row).or_default() += weight;
            }
        }
        if !weighted.is_empty() {
            let score = |s: &Session| scores.get(&s.row).copied().unwrap_or(0.0);
            sessions.retain(|s| score(s) > 0.0);
            // The sort is stable, so sessions with the same score stay newest first.
            sessions.sort_by(|a, b| score(b).total_cmp(&score(a)));
        }
        sessions.truncate(limit);
        weighted.sort_by(|a, b| b.0.total_cmp(&a.0));

        // The first message with each word, rarest word first. Ranking by relevance would
        // read every match in the whole history again for each session.
        let mut span = self.db.prepare_cached("SELECT min(id), max(id) FROM messages WHERE session = ?")?;
        let mut first = self.db.prepare_cached(
            "SELECT m.id, m.role, snippet(fts, 0, '', '', '…', 32)
             FROM fts CROSS JOIN messages m ON m.id = fts.rowid
             WHERE fts MATCH ? AND fts.rowid BETWEEN ? AND ? AND m.session = ?
             ORDER BY fts.rowid LIMIT 1",
        )?;
        let mut out = Vec::new();
        for session in sessions {
            let (from, to): (i64, i64) = span.query_row([session.row], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let mut excerpts: Vec<(i64, Role, String)> = Vec::new();
            for (_, term) in &weighted {
                let found = first
                    .query_row(params![term, from, to, session.row], |r| {
                        Ok((r.get(0)?, Role::parse(&r.get::<_, String>(1)?), r.get(2)?))
                    })
                    .optional()?;
                excerpts.extend(found.filter(|f| excerpts.iter().all(|e| e.0 != f.0)));
                if excerpts.len() == 3 {
                    break;
                }
            }
            out.push(Found { session, excerpts });
        }
        Ok(out)
    }

    pub fn by_id(&self, id: &str) -> Result<Option<Session>> {
        Ok(self
            .db
            .query_row(
                &format!(
                    "SELECT row, id, cwd, branch, CASE WHEN title <> '' THEN title ELSE prompt END, updated_at, tool
                     FROM sessions WHERE id = ? AND {} ORDER BY updated_at DESC LIMIT 1",
                    self.shown
                ),
                [id],
                session_from_row,
            )
            .optional()?)
    }

    /// Like `by_id`, also for the short ids that Claude Code gives to agents: how the id begins.
    pub fn by_any_id(&self, id: &str) -> Result<Option<Session>> {
        if id.len() != 8 {
            return self.by_id(id);
        }
        let full = self
            .db
            .query_row(
                "SELECT id FROM sessions WHERE substr(id, 1, 8) = ? ORDER BY updated_at DESC LIMIT 1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        full.map_or(Ok(None), |id| self.by_id(&id))
    }

    pub fn transcript(&self, session: i64) -> Result<PathBuf> {
        let path: String =
            self.db.query_row("SELECT path FROM sessions WHERE row = ?", [session], |r| r.get(0))?;
        Ok(path.into())
    }

    /// What a session ran with last.
    pub fn settings(&self, session: i64) -> Result<Settings> {
        let sql = "SELECT model, effort, mode FROM sessions WHERE row = ?";
        let read = |r: &rusqlite::Row| Ok(Settings { model: r.get(0)?, effort: r.get(1)?, mode: r.get(2)? });
        Ok(self.db.query_row(sql, [session], read)?)
    }

    /// Notes the mode that a session was seen in. Claude Code writes a new one to the transcript
    /// only with the next turn, and that replaces this.
    pub fn set_mode(&mut self, id: &str, mode: &str) -> Result<()> {
        let Some(session) = self.by_id(id)? else { return Ok(()) };
        // What was written before must not replace it later.
        if session.tool != Tool::OpenCode {
            self.update(&self.transcript(session.row)?, session.tool)?;
        }
        self.db.execute("UPDATE sessions SET mode = ? WHERE row = ?", params![mode, session.row])?;
        Ok(())
    }

    /// How many messages contain any of the words, per session row.
    pub fn hits(&self, query: &str) -> Result<HashMap<i64, usize>> {
        self.counted.get(self, query.into(), || self.count_hits(query))
    }

    fn count_hits(&self, query: &str) -> Result<HashMap<i64, usize>> {
        let Some(any) = any_term(query) else { return Ok(HashMap::new()) };
        let mut q = self.db.prepare_cached(
            "SELECT session, count(*) FROM messages
             WHERE id IN (SELECT rowid FROM fts WHERE fts MATCH ?) GROUP BY session",
        )?;
        let rows = q.query_map([any], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Ids of the messages in one session that contain any of the words, oldest first.
    pub fn matches(&self, session: i64, query: &str) -> Result<Vec<i64>> {
        self.matched.get(self, (session, query.into()), || self.find_matches(session, query))
    }

    fn find_matches(&self, session: i64, query: &str) -> Result<Vec<i64>> {
        let Some(any) = any_term(query) else { return Ok(Vec::new()) };
        let mut q = self.db.prepare_cached(
            "SELECT id FROM messages WHERE session = ?
             AND id IN (SELECT rowid FROM fts WHERE fts MATCH ?) ORDER BY id",
        )?;
        let rows = q.query_map(params![session, any], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The id of the message that was indexed last. Later ones have higher ids.
    pub fn last_message(&self) -> Result<i64> {
        Ok(self.db.query_row("SELECT coalesce(max(id), 0) FROM messages", [], |r| r.get(0))?)
    }

    /// The messages of a session after the one with this id.
    pub fn newer(&self, session: &str, after: i64) -> Result<Vec<(i64, Role)>> {
        let mut q = self.db.prepare_cached(
            "SELECT m.id, m.role FROM sessions s JOIN messages m ON m.session = s.row
             WHERE s.id = ? AND m.id > ? ORDER BY m.id",
        )?;
        let rows =
            q.query_map(params![session, after], |r| Ok((r.get(0)?, Role::parse(&r.get::<_, String>(1)?))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What Claude said or did last, unless a message from you came after it.
    pub fn latest(&self, session: i64) -> Result<Option<(Role, String)>> {
        let mut q = self
            .db
            .prepare_cached("SELECT role, text FROM messages WHERE session = ? ORDER BY id DESC LIMIT 1")?;
        let last = q.query_row([session], |r| Ok((Role::parse(&r.get::<_, String>(0)?), r.get(1)?)));
        Ok(last.optional()?.filter(|(role, _)| *role != Role::User))
    }

    pub fn stamp(&self) -> Result<Stamp> {
        let others = self.db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        Ok((others, self.db.total_changes()))
    }

    /// Part of a conversation: the end of it, or the part around one message.
    pub fn messages(&self, session: i64, around: Option<i64>) -> Result<Vec<Message>> {
        let (upto, before) = match around {
            Some(id) => (id, 50),
            None => (i64::MAX, PREVIEW_LIMIT),
        };
        let from: i64 = self.db.query_row(
            "SELECT coalesce(min(id), 0) FROM
             (SELECT id FROM messages WHERE session = ? AND id <= ? ORDER BY id DESC LIMIT ?)",
            params![session, upto, before],
            |r| r.get(0),
        )?;
        let mut q = self.db.prepare_cached(
            "SELECT id, role, text FROM messages WHERE session = ? AND id >= ? ORDER BY id LIMIT ?",
        )?;
        let tool = self.tool(session).unwrap_or_default();
        let rows = q.query_map(params![session, from, PREVIEW_LIMIT], |r| {
            Ok(Message { id: r.get(0)?, role: Role::parse(&r.get::<_, String>(1)?), text: r.get(2)?, tool })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// The row of a transcript, and how much of it was read.
/// Leaves out a transcript that cannot be read, which should not hide all the others.
/// When the index itself cannot be written, that goes for every transcript.
fn readable(update: Result<bool>) -> Result<bool> {
    use rusqlite::ErrorCode::{CannotOpen, DiskFull, ReadOnly, SystemIoFailure};
    match update {
        Err(e) if is_damaged(&e) => Err(e),
        Err(e) if matches!(code(&e), Some(CannotOpen | DiskFull | ReadOnly | SystemIoFailure)) => Err(e),
        other => Ok(other.unwrap_or(false)),
    }
}

/// Whether something failed because the file of the index is damaged.
pub fn is_damaged(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(code(e), Some(DatabaseCorrupt | NotADatabase))
}

fn code(e: &anyhow::Error) -> Option<rusqlite::ErrorCode> {
    e.downcast_ref::<rusqlite::Error>().and_then(rusqlite::Error::sqlite_error_code)
}

/// Deletes the file of an index, which the next one that opens it makes again.
pub fn delete(path: &Path) -> Result<()> {
    for end in ["-wal", "-shm", ""] {
        let mut file = path.as_os_str().to_owned();
        file.push(end);
        match fs::remove_file(&file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("could not delete {}", path.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

/// What reads a line of a file with a conversation.
fn parser(tool: Tool) -> fn(&str) -> Option<transcript::Entry> {
    if tool == Tool::Codex { rollout::parse_line } else { transcript::parse_line }
}

fn stored(db: &Connection, path: &Path) -> rusqlite::Result<Option<(i64, i64)>> {
    db.query_row("SELECT row, offset FROM sessions WHERE path = ?", [path.to_string_lossy()], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .optional()
}

/// What a row of `sessions` says about a session. Gathered over all the new lines and written
/// once, because a statement for each line takes longer than reading the line.
struct Facts {
    cwd: String,
    branch: String,
    title: String,
    prompt: String,
    settings: Settings,
    updated_at: i64,
}

impl Facts {
    fn read(db: &Connection, row: i64) -> rusqlite::Result<Facts> {
        let sql = "SELECT cwd, branch, title, prompt, model, effort, mode, updated_at
                   FROM sessions WHERE row = ?";
        db.prepare_cached(sql)?.query_row([row], |r| {
            Ok(Facts {
                cwd: r.get(0)?,
                branch: r.get(1)?,
                title: r.get(2)?,
                prompt: r.get(3)?,
                settings: Settings { model: r.get(4)?, effort: r.get(5)?, mode: r.get(6)? },
                updated_at: r.get(7)?,
            })
        })
    }

    fn write(&self, db: &Connection, row: i64, offset: i64) -> rusqlite::Result<()> {
        let Facts { cwd, branch, title, prompt, settings: Settings { model, effort, mode }, updated_at } =
            self;
        db.prepare_cached(
            "UPDATE sessions SET cwd = ?, branch = ?, title = ?, prompt = ?, model = ?, effort = ?,
             mode = ?, updated_at = ?, offset = ? WHERE row = ?",
        )?
        .execute(params![cwd, branch, title, prompt, model, effort, mode, updated_at, offset, row])?;
        Ok(())
    }
}

/// Adds messages to the end of a session with one statement. Each statement makes the full text
/// index write out what it has gathered, so one for each message is slow.
fn add_messages(db: &Connection, session: i64, messages: &[(Role, String)]) -> Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let rows = vec!["(?, ?, ?)"; messages.len()].join(", ");
    let sql = format!("INSERT INTO messages(session, role, text) VALUES {rows}");
    let mut insert = db.prepare(&sql)?;
    for (i, (role, text)) in messages.iter().enumerate() {
        insert.raw_bind_parameter(3 * i + 1, session)?;
        insert.raw_bind_parameter(3 * i + 2, role.as_str())?;
        insert.raw_bind_parameter(3 * i + 3, text)?;
    }
    insert.raw_execute()?;
    Ok(())
}

/// Like `String::from_utf8_lossy`, which is slow even when there is nothing to replace.
fn text_of(line: &[u8]) -> Cow<'_, str> {
    std::str::from_utf8(line).map_or_else(|_| String::from_utf8_lossy(line), Cow::Borrowed)
}

/// The lines of one answer can report less than its last line does, so keep the most.
fn add_usage(db: &Connection, session: i64, at: Option<i64>, usage: &Usage, subagent: bool) -> Result<()> {
    let t = &usage.tokens;
    db.prepare_cached(
        "INSERT INTO usage VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (id, session) DO UPDATE SET
           input = max(input, excluded.input), output = max(output, excluded.output),
           cache_write = max(cache_write, excluded.cache_write),
           cache_read = max(cache_read, excluded.cache_read)",
    )?
    .execute(params![
        usage.id,
        session,
        at.unwrap_or(0),
        usage.model,
        subagent,
        t.input,
        t.output,
        t.cache_write,
        t.cache_read
    ])?;
    Ok(())
}

fn session_from_row(r: &rusqlite::Row) -> rusqlite::Result<Session> {
    Ok(Session {
        row: r.get(0)?,
        id: r.get(1)?,
        cwd: r.get(2)?,
        branch: r.get(3)?,
        title: r.get(4)?,
        updated_at: r.get(5)?,
        tool: Tool::parse(&r.get::<_, String>(6)?),
    })
}

/// Words worth searching for. Pure punctuation has no tokens in the full text index.
pub fn terms(query: &str) -> impl Iterator<Item = &str> {
    query.split_whitespace().filter(|t| t.chars().any(char::is_alphanumeric))
}

fn any_term(query: &str) -> Option<String> {
    let any: Vec<String> = terms(query).map(fts_prefix).collect();
    (!any.is_empty()).then(|| any.join(" OR "))
}

/// Quoted so that FTS5 operators in the query are plain text; `*` matches prefixes.
fn fts_prefix(term: &str) -> String {
    format!("\"{}\"*", term.replace('"', "\"\""))
}

/// How Claude Code names the folder that holds a directory's transcripts.
pub fn folder_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// `<root>/<folder>/<file>.<extension>`, the layout of the transcripts and of the archive.
pub fn files(root: &Path, extension: &str) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let dirs = match fs::read_dir(root) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e).with_context(|| format!("could not read {}", root.display())),
    };
    for dir in dirs.flatten().map(|d| d.path()).filter(|p| p.is_dir()) {
        // Skipping a folder would drop its sessions from the index, so report it instead.
        let files = fs::read_dir(&dir).with_context(|| format!("could not read {}", dir.display()))?;
        out.extend(
            files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == extension)),
        );
    }
    Ok(out)
}

/// Transcripts of a session's subagents: `<session>/subagents/**/*.jsonl` next to its own.
fn subagents(session: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![session.with_extension("").join("subagents")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                out.push(path);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn line(role: &str, text: &str, minute: u32) -> String {
        format!(
            "{}\n",
            serde_json::json!({"type": role, "message": {"content": text}, "cwd": "/work/shop",
                "gitBranch": "main", "timestamp": format!("2026-12-31T10:{minute:02}:00Z")})
        )
    }

    fn setup() -> (tempfile::TempDir, Index, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("projects/-work-shop");
        fs::create_dir_all(&dir).unwrap();
        let index = Index::open(&tmp.path().join("i.db"), &tmp.path().join("projects")).unwrap();
        (tmp, index, dir)
    }

    fn append(path: &Path, text: &str) {
        let mut f = fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn a_repeated_search_finds_what_another_connection_added() {
        let (tmp, mut index, dir) = setup();
        append(&dir.join("s1.jsonl"), &line("user", "refund", 1));
        index.refresh().unwrap();
        let found = |index: &Index| {
            let sessions = index.search("refund").unwrap();
            let hits: usize = index.hits("refund").unwrap().values().sum();
            (sessions.len(), hits, index.matches(1, "refund").unwrap().len())
        };
        assert_eq!([found(&index), found(&index)], [(1, 1, 1); 2]);
        append(&dir.join("s1.jsonl"), &line("user", "refund again", 2));
        append(&dir.join("s2.jsonl"), &line("user", "another refund", 2));
        let mut other = Index::open(&tmp.path().join("i.db"), &tmp.path().join("projects")).unwrap();
        other.refresh().unwrap();
        assert_eq!(found(&index), (2, 3, 2));
        fs::remove_file(dir.join("s2.jsonl")).unwrap();
        index.refresh().unwrap();
        assert_eq!(found(&index), (1, 2, 2));
    }

    #[test]
    fn many_messages_keep_their_order() {
        let (_tmp, mut index, dir) = setup();
        let count = 2 * BATCH + 3;
        let text: String = (0..count).map(|i| line("user", &format!("number{i}"), 1)).collect();
        append(&dir.join("s1.jsonl"), &text);
        index.refresh().unwrap();
        let session = index.by_id("s1").unwrap().unwrap();
        assert_eq!((session.title.as_str(), session.cwd.as_str()), ("number0", "/work/shop"));
        let messages = index.messages(session.row, None).unwrap();
        let wanted: Vec<String> = (0..count).map(|i| format!("number{i}")).collect();
        assert_eq!(messages.into_iter().map(|m| m.text).collect::<Vec<_>>(), wanted);
        for i in [0, BATCH - 1, BATCH, count - 1] {
            assert!(!index.matches(session.row, &format!("number{i}")).unwrap().is_empty());
        }
    }

    #[test]
    fn a_mode_that_was_seen_counts_until_the_transcript_has_a_newer_one() {
        let (_tmp, mut index, dir) = setup();
        let file = dir.join("s1.jsonl");
        let mode = |name: &str| format!("{{\"type\":\"permission-mode\",\"permissionMode\":\"{name}\"}}\n");
        append(&file, &(line("user", "hi", 1) + &mode("default")));
        index.refresh().unwrap();
        let now = |index: &Index| index.settings(1).unwrap().mode.unwrap();
        assert_eq!(now(&index), "default");
        append(&file, &mode("default"));
        index.set_mode("s1", "plan").unwrap();
        index.refresh().unwrap();
        assert_eq!(now(&index), "plan");
        append(&file, &mode("auto"));
        index.refresh().unwrap();
        assert_eq!(now(&index), "auto");
    }

    #[test]
    fn indexes_appended_lines_once_and_waits_for_partial_ones() {
        let (_tmp, mut index, dir) = setup();
        let file = dir.join("s1.jsonl");
        append(&file, &line("user", "Fix the checkout", 1));
        assert!(index.refresh().unwrap());
        assert!(!index.refresh().unwrap());

        let next = line("assistant", "Found a rounding bug", 2);
        let (a, b) = next.split_at(30);
        append(&file, a);
        assert!(!index.refresh().unwrap());
        append(&file, b);
        assert!(index.refresh().unwrap());

        let s = index.by_id("s1").unwrap().unwrap();
        assert_eq!((s.title.as_str(), s.cwd.as_str()), ("Fix the checkout", "/work/shop"));
        assert_eq!(index.messages(s.row, None).unwrap().len(), 2);
    }

    #[test]
    fn a_full_disk_is_reported_and_leaves_what_was_indexed() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("projects/p");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("s1.jsonl"), line("user", "first", 1)).unwrap();
        let mut index = Index::open(&tmp.path().join("i.db"), &tmp.path().join("projects")).unwrap();
        index.refresh().unwrap();
        index.db.pragma_update(None, "max_page_count", 1).unwrap();
        let long: String = (0..20_000).map(|i| format!("word{i} ")).collect();
        fs::write(folder.join("s2.jsonl"), line("user", &long, 2)).unwrap();
        assert!(index.refresh().unwrap_err().to_string().contains("full"));
        assert_eq!(index.search("first").unwrap().len(), 1);
    }

    #[test]
    fn searches_across_messages_prefixes_accents_and_odd_input() {
        let (_tmp, mut index, dir) = setup();
        append(
            &dir.join("s1.jsonl"),
            &(line("user", "Arregla la facturación", 1) + &line("assistant", "Rounding fixed", 2)),
        );
        append(&dir.join("s2.jsonl"), &line("user", "Write docs", 3));
        index.refresh().unwrap();
        let ids = |q: &str| index.search(q).unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(""), ["s2", "s1"]);
        assert_eq!(ids("facturacion round"), ["s1"]);
        assert_eq!(ids("shop"), ["s2", "s1"]);
        assert!(ids("round docs").is_empty());
        for odd in ["\"", "AND OR", "a* (b", "-x", "NEAR(", "col:x", "%"] {
            ids(odd);
        }
    }

    #[test]
    fn preview_points_at_the_first_match() {
        let (_tmp, mut index, dir) = setup();
        let body: String = (0..200).map(|i| line("user", &format!("message number{i}x"), 1)).collect();
        append(&dir.join("s1.jsonl"), &body);
        index.refresh().unwrap();
        let row = index.by_id("s1").unwrap().unwrap().row;
        let matches = index.matches(row, "number120x number130x").unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(index.hits("number120x number130x").unwrap()[&row], 2);
        let messages = index.messages(row, Some(matches[0])).unwrap();
        let hit = messages.iter().find(|m| m.id == matches[0]).unwrap();
        assert_eq!(hit.text, "message number120x");
        assert_eq!(messages.last().unwrap().text, "message number199x");
    }

    #[test]
    fn follows_rewritten_and_deleted_transcripts() {
        let (_tmp, mut index, dir) = setup();
        let file = dir.join("s1.jsonl");
        append(&file, &(line("user", "original words", 1) + &line("user", "more", 2)));
        index.refresh().unwrap();
        fs::write(&file, line("user", "replaced", 1)).unwrap();
        index.refresh().unwrap();
        assert!(index.search("original").unwrap().is_empty());
        assert_eq!(index.search("replaced").unwrap().len(), 1);
        fs::remove_file(&file).unwrap();
        assert!(index.refresh().unwrap());
        assert!(index.search("").unwrap().is_empty());
    }

    #[test]
    fn keeps_the_directory_that_can_resume() {
        let (_tmp, mut index, dir) = setup();
        let moved = line("user", "a", 1).replace("/work/shop", "/work/other");
        append(&dir.join("s1.jsonl"), &(moved.clone() + &line("user", "b", 2) + &moved));
        index.refresh().unwrap();
        assert_eq!(index.by_id("s1").unwrap().unwrap().cwd, "/work/shop");
    }

    /// Makes a transcript look unused for a while, so that the archive takes it.
    fn quiet(path: &Path, days: u64) {
        let at = std::time::SystemTime::now() - Duration::from_secs(days * 86400);
        fs::OpenOptions::new().append(true).open(path).unwrap().set_modified(at).unwrap();
    }

    #[test]
    fn saves_every_transcript_when_it_saves_several_at_once() {
        let (tmp, index, dir) = setup();
        let archive = Archive::new(tmp.path().join("archive"), &tmp.path().join("projects"));
        let index = index.with_archive(archive.clone());
        let files: Vec<PathBuf> = (0..30).map(|i| dir.join(format!("s{i}.jsonl"))).collect();
        for (i, file) in files.iter().enumerate() {
            append(file, &line("user", &format!("words {i}"), 1));
            quiet(file, 3);
        }
        // One that cannot be saved does not stop the others.
        archive.turn_on().unwrap();
        let folder = archive.root.join(dir.file_name().unwrap());
        fs::create_dir_all(folder.join("s7.jsonl.gz/in the way")).unwrap();
        // Newer than what is in the way, so that it counts as not saved yet.
        fs::File::open(&files[7])
            .unwrap()
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(3600))
            .unwrap();
        let counts = Mutex::new(Vec::new());
        let result = index.save_on(4, |done, total| counts.lock().unwrap().push((done, total)));
        assert!(result.unwrap_err().to_string().contains("s7"));
        let mut counts = counts.into_inner().unwrap();
        counts.sort();
        assert_eq!(counts, (1..=30).map(|i| (i, 30)).collect::<Vec<_>>());
        for (i, file) in files.iter().enumerate().filter(|(i, _)| *i != 7) {
            let mut copy = Vec::new();
            archive.read(file).unwrap().read_to_end(&mut copy).unwrap();
            assert_eq!(copy, fs::read(file).unwrap(), "{i}");
        }
    }

    #[test]
    fn archive_keeps_restores_and_reindexes_deleted_sessions() {
        let (tmp, index, dir) = setup();
        let projects = tmp.path().join("projects");
        let archive = Archive::new(tmp.path().join("archive"), &projects);
        let mut index = index.with_archive(archive.clone());
        let file = dir.join("s1.jsonl");
        append(&file, &line("user", "first words", 1));
        quiet(&file, 3);
        index.refresh().unwrap();
        index.save_transcripts().unwrap();
        assert!(!archive.root.exists(), "nothing is saved until it is turned on");

        archive.turn_on().unwrap();
        index.save_transcripts().unwrap();
        append(&file, &line("assistant", "later words", 2));
        index.save_transcripts().unwrap();
        quiet(&file, 2);
        index.refresh().unwrap();
        index.save_transcripts().unwrap();
        let original = fs::read(&file).unwrap();
        let busy = dir.join("s2.jsonl");
        append(&busy, &line("user", "still busy", 1));
        index.refresh().unwrap();
        index.save_transcripts().unwrap();
        assert_eq!(archive.size().unwrap().0, 1);

        // Claude Code removes the folder too once it is empty.
        fs::remove_dir_all(&dir).unwrap();
        assert!(index.refresh().unwrap());
        assert!(!index.refresh().unwrap());
        assert_eq!(index.search("").unwrap().len(), 1);
        let row = index.search("later").unwrap()[0].row;
        assert!(index.is_archived(row).unwrap());

        // Saved sessions stay when the archive is off, and when the index is rebuilt.
        archive.turn_off().unwrap();
        let mut rebuilt =
            Index::open(&tmp.path().join("new.db"), &projects).unwrap().with_archive(archive.clone());
        assert!(rebuilt.refresh().unwrap());
        assert!(!rebuilt.refresh().unwrap());
        let found = rebuilt.search("first later").unwrap();
        assert_eq!((found.len(), found[0].cwd.as_str()), (1, "/work/shop"));

        // A restored session goes on in the same file, and nothing is indexed twice.
        index.restore(row).unwrap();
        assert_eq!(fs::read(&file).unwrap(), original);
        assert!(!index.is_archived(row).unwrap());
        append(&file, &line("user", "resumed", 3));
        index.restore(row).unwrap();
        index.refresh().unwrap();
        assert_eq!(index.messages(row, None).unwrap().len(), 3);

        // Deleting the copy forgets the session.
        fs::remove_file(&file).unwrap();
        fs::remove_dir_all(&archive.root).unwrap();
        index.refresh().unwrap();
        assert!(index.search("").unwrap().is_empty());
    }

    #[test]
    fn archived_sessions_keep_their_usage() {
        let (tmp, index, dir) = setup();
        let projects = tmp.path().join("projects");
        let archive = Archive::new(tmp.path().join("archive"), &projects);
        let mut index = index.with_archive(archive.clone());
        let answer = serde_json::json!({"type": "assistant", "cwd": "/work/shop",
            "timestamp": "2026-12-31T10:00:00Z", "message": {"id": "m1", "model": "claude-opus-5-6",
            "content": [{"type": "text", "text": "Done"}], "usage": {"input_tokens": 1, "output_tokens": 99}}});
        append(&dir.join("s1.jsonl"), &format!("{answer}\n"));
        quiet(&dir.join("s1.jsonl"), 1);
        archive.turn_on().unwrap();
        index.refresh().unwrap();
        index.save_transcripts().unwrap();
        fs::remove_dir_all(&dir).unwrap();
        index.refresh().unwrap();
        let total = |index: &Index| index.usage().unwrap().iter().map(|u| u.tokens.total()).sum::<i64>();
        assert_eq!(total(&index), 100);
        let mut rebuilt = Index::open(&tmp.path().join("new.db"), &projects).unwrap().with_archive(archive);
        rebuilt.refresh().unwrap();
        assert_eq!(total(&rebuilt), 100);
    }

    #[cfg(unix)]
    #[test]
    fn archive_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (tmp, index, dir) = setup();
        let archive = Archive::new(tmp.path().join("data/archive"), &tmp.path().join("projects"));
        let index = index.with_archive(archive.clone());
        append(&dir.join("s1.jsonl"), &line("user", "secret", 1));
        quiet(&dir.join("s1.jsonl"), 1);
        archive.turn_on().unwrap();
        index.save_transcripts().unwrap();
        let mode = |p: &str| fs::metadata(archive.root.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(""), mode("-work-shop"), mode("-work-shop/s1.jsonl.gz")), (0o700, 0o700, 0o600));
    }

    #[test]
    fn counts_each_answer_once_with_its_subagents() {
        let (_tmp, mut index, dir) = setup();
        let answer = |id: &str, output: i64, sidechain: bool| {
            let line = serde_json::json!({"type": "assistant", "isSidechain": sidechain, "cwd": "/work/shop",
                "timestamp": "2026-12-31T10:00:00Z", "message": {"id": id, "model": "claude-opus-5-6",
                "content": [], "usage": {"input_tokens": 1, "output_tokens": output}}});
            format!("{line}\n")
        };
        let total = |index: &Index| index.usage().unwrap().iter().map(|u| u.tokens.total()).sum::<i64>();
        // Two lines of one answer, where the first was written before the answer ended.
        append(&dir.join("s1.jsonl"), &(answer("m1", 5, false) + &answer("m1", 99, false)));
        index.refresh().unwrap();
        assert_eq!(total(&index), 100);

        let sub = dir.join("s1/subagents");
        fs::create_dir_all(&sub).unwrap();
        append(&sub.join("agent-a.jsonl"), &answer("m2", 49, true));
        assert!(index.refresh().unwrap());
        assert!(!index.refresh().unwrap());
        assert_eq!(total(&index), 150);
        assert_eq!(index.usage().unwrap().iter().filter(|u| u.subagent).count(), 1);

        // A fork starts with a copy of the conversation.
        append(&dir.join("s2.jsonl"), &(answer("m1", 99, false) + &answer("m3", 9, false)));
        index.refresh().unwrap();
        assert_eq!(total(&index), 160);

        fs::remove_file(dir.join("s1.jsonl")).unwrap();
        index.refresh().unwrap();
        assert_eq!(total(&index), 110);
    }

    #[cfg(unix)]
    #[test]
    fn index_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (tmp, _index, _) = setup();
        let mode = fs::metadata(tmp.path().join("i.db")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
