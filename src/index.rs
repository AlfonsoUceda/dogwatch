//! SQLite index over the transcripts. It is a cache: it can be deleted at any time, and
//! a session leaves it when Claude Code removes the transcript.

use crate::transcript::{self, Role, Tokens, Usage};
use crate::usage::Used;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params, params_from_iter};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SCHEMA_VERSION: i64 = 2;
/// Most messages loaded into the preview at once.
const PREVIEW_LIMIT: i64 = 1500;

pub struct Index {
    db: Connection,
    projects: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub row: i64,
    pub id: String,
    pub cwd: String,
    pub branch: String,
    pub title: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub id: i64,
    pub role: Role,
    pub text: String,
}

pub fn default_path(projects: &Path) -> Result<PathBuf> {
    let mut h = DefaultHasher::new();
    projects.hash(&mut h);
    let dir = dirs::cache_dir().context("no cache directory for this user")?;
    Ok(dir.join("dogwatch").join(format!("{:016x}.db", h.finish())))
}

impl Index {
    pub fn open(path: &Path, projects: &Path) -> Result<Index> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        create_private(path)?;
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
                   updated_at INTEGER NOT NULL DEFAULT 0, offset INTEGER NOT NULL DEFAULT 0);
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
        Ok(Index { db, projects: projects.to_path_buf() })
    }

    /// Brings the index up to date, reading only what was appended since last time.
    /// Returns whether anything changed.
    pub fn refresh(&mut self) -> Result<bool> {
        let files = transcripts(&self.projects)?;
        let mut changed = false;
        for path in &files {
            // One unreadable transcript should not hide all the others.
            changed |= self.update(path).unwrap_or(false);
            for agent in subagents(path) {
                changed |= self.update_subagent(path, &agent).unwrap_or(false);
            }
        }
        let known: Vec<(i64, String)> = {
            let mut q = self.db.prepare("SELECT row, path FROM sessions")?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
        };
        let present: HashSet<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        for (row, path) in known {
            if !present.contains(&path) {
                let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                tx.execute("DELETE FROM messages WHERE session = ?", [row])?;
                tx.execute("DELETE FROM usage WHERE session = ?", [row])?;
                tx.execute("DELETE FROM agent_files WHERE session = ?", [row])?;
                tx.execute("DELETE FROM sessions WHERE row = ?", [row])?;
                tx.commit()?;
                changed = true;
            }
        }
        Ok(changed)
    }

    fn update(&mut self, path: &Path) -> Result<bool> {
        let key = path.to_string_lossy().into_owned();
        let mut file = File::open(path)?;
        let size = file.metadata()?.len() as i64;
        let stored = |db: &Connection| {
            db.query_row("SELECT row, offset FROM sessions WHERE path = ?", [&key], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
            .optional()
        };
        if stored(&self.db)?.is_some_and(|(_, offset)| offset == size) {
            return Ok(false);
        }

        // Read the offset again under the write lock: another dogwatch may be indexing.
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (row, mut offset) = match stored(&tx)? {
            Some(found) => found,
            None => {
                let id = path.file_stem().unwrap_or_default().to_string_lossy();
                tx.execute("INSERT INTO sessions(path, id) VALUES (?, ?)", params![key, id])?;
                (tx.last_insert_rowid(), 0)
            }
        };
        if offset > size {
            // The file was rewritten, so start over.
            tx.execute("DELETE FROM messages WHERE session = ?", [row])?;
            tx.execute("DELETE FROM usage WHERE session = ? AND subagent = 0", [row])?;
            tx.execute(
                "UPDATE sessions SET cwd='', branch='', title='', prompt='', updated_at=0 WHERE row = ?",
                [row],
            )?;
            offset = 0;
        }

        let folder = path.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
        let start = offset;
        file.seek(SeekFrom::Start(offset as u64))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            // A line without its newline is still being written. Take it next time.
            if n == 0 || line.last() != Some(&b'\n') {
                break;
            }
            offset += n as i64;
            let Some(entry) = transcript::parse_line(&String::from_utf8_lossy(&line)) else {
                continue;
            };
            if let Some(cwd) = &entry.cwd {
                // `claude --resume` looks the session up by the folder it was started in,
                // so prefer the directory that this transcript's folder is named after.
                tx.execute(
                    "UPDATE sessions SET cwd = ?1 WHERE row = ?2 AND (cwd = '' OR (?3 AND cwd <> ?1))",
                    params![cwd, row, folder_name(cwd) == folder],
                )?;
            }
            if let Some(branch) = &entry.branch {
                tx.execute("UPDATE sessions SET branch = ? WHERE row = ?", params![branch, row])?;
            }
            if let Some(title) = &entry.title {
                tx.execute("UPDATE sessions SET title = ? WHERE row = ?", params![title, row])?;
            }
            if let Some(at) = entry.at {
                tx.execute(
                    "UPDATE sessions SET updated_at = max(updated_at, ?) WHERE row = ?",
                    params![at, row],
                )?;
            }
            if let Some(usage) = &entry.usage {
                add_usage(&tx, row, entry.at, usage, false)?;
            }
            for (role, text) in &entry.messages {
                tx.prepare_cached("INSERT INTO messages(session, role, text) VALUES (?, ?, ?)")?
                    .execute(params![row, role.as_str(), text])?;
                if *role == Role::User {
                    let prompt: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    let prompt: String = prompt.chars().take(200).collect();
                    tx.execute(
                        "UPDATE sessions SET prompt = ? WHERE row = ? AND prompt = ''",
                        params![prompt, row],
                    )?;
                }
            }
        }
        tx.execute("UPDATE sessions SET offset = ? WHERE row = ?", params![offset, row])?;
        tx.commit()?;
        Ok(offset != start)
    }

    /// Adds the tokens of a subagent to the session that started it.
    fn update_subagent(&mut self, session: &Path, path: &Path) -> Result<bool> {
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
        let row: i64 =
            tx.query_row("SELECT row FROM sessions WHERE path = ?", [session.to_string_lossy()], |r| {
                r.get(0)
            })?;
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
            let entry = transcript::parse_line(&String::from_utf8_lossy(&line)).unwrap_or_default();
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
        let mut q = self.db.prepare_cached(
            "SELECT session, date(at / 1000, 'unixepoch', 'localtime') AS day, model, subagent,
                    sum(input), sum(output), sum(cache_write), sum(cache_read)
             FROM usage u
             WHERE NOT EXISTS (SELECT 1 FROM usage o WHERE o.id = u.id AND o.session < u.session)
             GROUP BY session, day, model, subagent",
        )?;
        let rows = q.query_map([], |r| {
            Ok(Used {
                session: r.get(0)?,
                day: r.get::<_, String>(1)?.parse().unwrap_or_default(),
                model: r.get(2)?,
                subagent: r.get(3)?,
                tokens: Tokens {
                    input: r.get(4)?,
                    output: r.get(5)?,
                    cache_write: r.get(6)?,
                    cache_read: r.get(7)?,
                },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every session, also those without a conversation to show.
    pub fn sessions(&self) -> Result<Vec<Session>> {
        let mut q = self.db.prepare_cached(
            "SELECT row, id, cwd, branch, CASE WHEN title <> '' THEN title ELSE prompt END, updated_at
             FROM sessions",
        )?;
        let rows = q.query_map([], session_from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Sessions where every word of the query appears somewhere, newest first.
    pub fn search(&self, query: &str) -> Result<Vec<Session>> {
        let mut sql = String::from(
            "SELECT row, id, cwd, branch, CASE WHEN title <> '' THEN title ELSE prompt END, updated_at
             FROM sessions WHERE EXISTS (SELECT 1 FROM messages WHERE session = sessions.row)",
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

    pub fn by_id(&self, id: &str) -> Result<Option<Session>> {
        Ok(self
            .db
            .query_row(
                "SELECT row, id, cwd, branch, CASE WHEN title <> '' THEN title ELSE prompt END, updated_at
                 FROM sessions WHERE id = ? ORDER BY updated_at DESC LIMIT 1",
                [id],
                session_from_row,
            )
            .optional()?)
    }

    /// How many messages contain any of the words, per session row.
    pub fn hits(&self, query: &str) -> Result<HashMap<i64, usize>> {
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
        let Some(any) = any_term(query) else { return Ok(Vec::new()) };
        let mut q = self.db.prepare_cached(
            "SELECT id FROM messages WHERE session = ?
             AND id IN (SELECT rowid FROM fts WHERE fts MATCH ?) ORDER BY id",
        )?;
        let rows = q.query_map(params![session, any], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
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
        let rows = q.query_map(params![session, from, PREVIEW_LIMIT], |r| {
            Ok(Message { id: r.get(0)?, role: Role::parse(&r.get::<_, String>(1)?), text: r.get(2)? })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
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
fn folder_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// `<projects>/<folder>/<session>.jsonl`. Subagent transcripts sit deeper and are left out.
fn transcripts(projects: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let dirs = match fs::read_dir(projects) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e).with_context(|| format!("could not read {}", projects.display())),
    };
    for dir in dirs.flatten().map(|d| d.path()).filter(|p| p.is_dir()) {
        // Skipping a folder would drop its sessions from the index, so report it instead.
        let files = fs::read_dir(&dir).with_context(|| format!("could not read {}", dir.display()))?;
        out.extend(files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl")));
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

/// Transcripts can hold secrets, so the copy in the index is readable by its owner only.
fn create_private(path: &Path) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).with_context(|| format!("could not create {}", path.display()))?;
    Ok(())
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
