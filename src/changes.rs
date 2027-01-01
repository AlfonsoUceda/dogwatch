//! What an agent changed: the git branch of its folder, and the diff since that branch
//! left the main one. Only reads, and never takes git's locks, so it cannot get in the
//! way of an agent that is committing.

use crate::agents;
use crate::transcript;
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// How long git can take. On a network drive that is gone, it would never end.
const PATIENCE: Duration = Duration::from_secs(60);
/// Most output read from `git diff`.
const MAX_DIFF: u64 = 4 << 20;
/// Most lines kept of one file, so that a lock file does not bury the rest.
const MAX_LINES: usize = 2000;
/// Most new files read, and the most read of each.
const MAX_NEW_FILES: usize = 300;
const MAX_NEW_FILE: u64 = 1 << 20;

/// Whose changes to read.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub key: String,
    pub cwd: String,
    pub transcript: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    /// Top folder of the checkout that was compared.
    pub folder: String,
    pub branch: String,
    /// What the folder is compared with; `None` when only uncommitted work can be shown.
    pub base: Option<String>,
    /// Commits since the base.
    pub commits: usize,
    /// Files with work that is not committed.
    pub uncommitted: usize,
    pub files: Vec<FileChange>,
    /// Whether there was more than fits.
    pub cut: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Changed,
    Added,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileChange {
    pub path: String,
    /// The earlier path of a renamed file.
    pub from: Option<String>,
    pub kind: Kind,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<DiffLine>,
    /// Lines left out of `lines`.
    pub hidden: usize,
    /// Why there are no lines to show.
    pub note: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DiffLine {
    /// Start of a changed part, with the code it is in when git knows.
    Part(String),
    Same(usize, String),
    Added(usize, String),
    Removed(String),
}

pub fn read(target: &Target) -> Result<Changes> {
    let top = locate(target)?;
    let head = git(&top, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok();
    let branch = match text(&top, &["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        Some(branch) => branch,
        None => {
            format!("no branch, at {}", text(&top, &["rev-parse", "--short", "HEAD"]).unwrap_or_default())
        }
    };
    let status = git(&top, &["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
    let (uncommitted, new_files) = parse_status(&status, head.is_none());

    let mut changes = Changes {
        folder: top.to_string_lossy().into_owned(),
        branch: transcript::clean(&branch),
        uncommitted,
        ..Default::default()
    };
    if head.is_some() {
        let base = base(&top, &branch);
        let from = base.as_ref().map_or("HEAD", |b| &b.commit);
        let (diff, cut) = diff(&top, from)?;
        changes.files = parse_diff(&diff);
        changes.cut = cut;
        if let Some(base) = base {
            changes.commits = base.distance;
            changes.base = Some(base.name);
        }
    }
    changes.cut |= new_files.len() > MAX_NEW_FILES;
    changes.files.extend(new_files.iter().take(MAX_NEW_FILES).map(|path| new_file(&top, path)));
    changes.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

/// The checkout an agent works in. Claude Code moves a background agent into a worktree of
/// its own before it edits, so follow it there when its transcript says so.
fn locate(target: &Target) -> Result<PathBuf> {
    let start = Path::new(&target.cwd);
    let last = target.transcript.as_deref().and_then(transcript::last_cwd);
    let moved = last.filter(|l| *l != target.cwd).and_then(|l| checkout(Path::new(&l)).ok());
    match (checkout(start), moved) {
        // An agent also visits other folders. Only a worktree of the same repository is its own.
        (Ok(here), Some(there)) if there.linked && there.repository == here.repository => Ok(there.top),
        (Ok(here), _) => Ok(here.top),
        (Err(_), Some(there)) if start.is_dir() => Ok(there.top),
        (Err(e), _) => Err(e),
    }
}

/// The checkout an agent works in, when that is on a branch other than the main one.
pub fn own_branch(target: &Target) -> Option<PathBuf> {
    let top = locate(target).ok()?;
    let branch = text(&top, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let main = text(&top, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]);
    let is_main = match main.as_deref().and_then(|name| name.strip_prefix("origin/")) {
        Some(main) => branch == main,
        None => ["main", "master"].contains(&branch.as_str()),
    };
    (!is_main).then_some(top)
}

/// Whether a folder is the top of a worktree that Claude Code made.
pub fn is_own_worktree(dir: &Path) -> bool {
    let made = dir.parent().is_some_and(|p| p.ends_with(".claude/worktrees"));
    made && checkout(dir).is_ok_and(|c| c.linked && c.top.canonicalize().is_ok_and(|top| top == dir))
}

/// The entries that git ignores in a worktree, except for the ones that are the same in the main
/// checkout, where Claude Code can have copied them from. Ends folders with a slash.
pub fn ignored(worktree: &Path) -> Result<Vec<PathBuf>> {
    let args = ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"];
    let out = git(worktree, &args)?;
    // A bare repository has no files to compare with.
    let common = checkout(worktree)?.repository;
    let main = common.parent().filter(|_| common.ends_with(".git"));
    let listed: Vec<PathBuf> = out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(bytes_to_path).collect();
    // Git can list a folder and also what is in it.
    let known: HashSet<&Path> = listed.iter().map(PathBuf::as_path).collect();
    let inside = |path: &Path| path.ancestors().skip(1).any(|p| known.contains(p));
    let paths = listed.iter().filter(|path| !inside(path));
    let paths = paths.filter(|path| !can_be_made_again(path));
    let own = paths.filter(|path| !is_copy(&worktree.join(path), main.map(|m| m.join(path)).as_deref()));
    Ok(own.cloned().collect())
}

/// Whether Claude Code made worktrees in the repository of a folder.
pub fn has_worktrees(dir: &Path) -> bool {
    let project = checkout(dir).ok().and_then(|c| Some(c.repository.parent()?.join(".claude/worktrees")));
    project.and_then(|made| fs::read_dir(made).ok()).is_some_and(|mut entries| entries.next().is_some())
}

/// Changes when something is written to these files, or to what is in these folders. Goes by size
/// and time, because there can be gigabytes.
pub fn fingerprint(folder: &Path, paths: &[PathBuf]) -> u64 {
    fn add(path: &Path, hasher: &mut DefaultHasher) {
        path.hash(hasher);
        let Ok(meta) = fs::symlink_metadata(path) else { return };
        if !meta.is_dir() {
            (meta.len(), meta.modified().ok()).hash(hasher);
            return;
        }
        let mut entries: Vec<PathBuf> =
            fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect();
        entries.sort();
        entries.iter().for_each(|entry| add(entry, hasher));
    }
    let mut hasher = DefaultHasher::new();
    paths.iter().for_each(|path| add(&folder.join(path), &mut hasher));
    hasher.finish()
}

/// Whether a path is what tools leave behind and make again: packages, builds, caches and logs.
fn can_be_made_again(path: &Path) -> bool {
    const FOLDERS: &[&str] = &[
        "target",
        "node_modules",
        "bower_components",
        "vendor",
        "Pods",
        "DerivedData",
        "dist",
        "build",
        "out",
        "coverage",
        "htmlcov",
        "venv",
        ".venv",
        "__pycache__",
        ".tox",
        ".nox",
        ".gradle",
        ".next",
        ".nuxt",
        ".turbo",
        ".svelte-kit",
        ".parcel-cache",
        ".cache",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        ".terraform",
        ".bundle",
    ];
    const FILES: &[&str] = &[".DS_Store", "Thumbs.db", ".eslintcache", ".coverage"];
    const ENDINGS: &[&str] = &["pyc", "log", "tsbuildinfo"];
    let is = |name: Option<&std::ffi::OsStr>, of: &[&str]| {
        name.and_then(|n| n.to_str()).is_some_and(|n| of.contains(&n))
    };
    // Git ends folders with a slash. A file can have the name of such a folder too.
    let folder = path.to_string_lossy().ends_with('/');
    let parents = path.ancestors().skip(usize::from(!folder));
    parents.into_iter().any(|p| is(p.file_name(), FOLDERS))
        || !folder && (is(path.file_name(), FILES) || is(path.extension(), ENDINGS))
}

/// Whether deleting something loses nothing, because `other` is the same or it is only a link.
fn is_copy(path: &Path, other: Option<&Path>) -> bool {
    /// Larger files count as different, to be quick.
    const MOST: u64 = 16 << 20;
    let Ok(kind) = fs::symlink_metadata(path) else { return false };
    if kind.is_symlink() {
        return true;
    }
    if kind.is_dir() {
        let Ok(mut entries) = fs::read_dir(path) else { return false };
        return entries.all(|entry| {
            entry.is_ok_and(|e| {
                let name = e.file_name();
                let inner = if e.file_type().is_ok_and(|t| t.is_dir()) {
                    // With the slash that git gives folders.
                    Path::new(&name).join("")
                } else {
                    PathBuf::from(&name)
                };
                can_be_made_again(&inner) || is_copy(&e.path(), other.map(|o| o.join(&name)).as_deref())
            })
        });
    }
    let same_size = |o: &&Path| fs::metadata(o).is_ok_and(|m| m.is_file() && m.len() == kind.len());
    let Some(other) = other.filter(same_size).filter(|_| kind.is_file() && kind.len() <= MOST) else {
        return false;
    };
    matches!((fs::read(path), fs::read(other)), (Ok(a), Ok(b)) if a == b)
}

struct Checkout {
    top: PathBuf,
    repository: PathBuf,
    /// Whether it is a worktree next to the main checkout.
    linked: bool,
}

fn checkout(dir: &Path) -> Result<Checkout> {
    if !dir.is_dir() {
        bail!("Its folder no longer exists.");
    }
    let ask = |what| git(dir, &["rev-parse", what]).map(|out| dir.join(line(&out)));
    let top = ask("--show-toplevel")?;
    let real = |path: PathBuf| path.canonicalize().unwrap_or(path);
    let repository = real(ask("--git-common-dir")?);
    let linked = real(ask("--git-dir")?) != repository;
    Ok(Checkout { top, repository, linked })
}

struct Base {
    name: String,
    commit: String,
    distance: usize,
}

/// Where the current branch left the main one. The local and the remote main branch can
/// each be out of date, so the one that shares the most with this branch counts.
fn base(top: &Path, branch: &str) -> Option<Base> {
    let exists = |name: &&str| git(top, &["rev-parse", "--verify", "--quiet", name]).is_ok();
    let remote = text(top, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"])
        .filter(|name| exists(&name.as_str()))
        .or_else(|| ["origin/main", "origin/master"].into_iter().find(exists).map(String::from));
    let local = match remote.as_deref().and_then(|r| r.strip_prefix("origin/")) {
        Some(name) => Some(name).filter(exists),
        None => ["main", "master"].into_iter().find(exists),
    };
    let local = local.filter(|name| *name != branch).map(String::from);
    let mut found: Vec<Base> = [local, remote]
        .into_iter()
        .flatten()
        .filter_map(|name| {
            let commit = text(top, &["merge-base", &name, "HEAD"])?;
            let distance = text(top, &["rev-list", "--count", &format!("{commit}..HEAD")])?.parse().ok()?;
            Some(Base { name, commit, distance })
        })
        .collect();
    found.sort_by_key(|b| b.distance);
    found.into_iter().next()
}

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .args(["--no-optional-locks", "-c", "core.quotePath=false", "-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C");
    // Set when dogwatch itself was started by git, and would point at the wrong repository.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_PREFIX"] {
        command.env_remove(name);
    }
    command
}

pub fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let missing = |e: &anyhow::Error| {
        e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == ErrorKind::NotFound)
    };
    let out = match agents::run(&mut command(dir, args), PATIENCE) {
        Err(e) if missing(&e) => bail!("Install git to see what agents changed."),
        out => out.context("could not run git")?,
    };
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        if why.contains("not a git repository") {
            bail!("Its folder is not in a git repository.");
        }
        bail!("git: {}", transcript::clean(why.lines().next().unwrap_or("no error message")));
    }
    Ok(out.stdout)
}

fn line(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim_end_matches(['\n', '\r']).to_string()
}

pub fn text(dir: &Path, args: &[&str]) -> Option<String> {
    git(dir, args).ok().map(|out| line(&out)).filter(|t| !t.is_empty())
}

/// The diff from a commit to the files on disk, and whether it was cut short.
fn diff(top: &Path, from: &str) -> Result<(String, bool)> {
    // Settings and helper programs of the repository must not change the format.
    let args = [
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--submodule=short",
        "--find-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        from,
        "--",
    ];
    read_diff(command(top, &args), PATIENCE)
}

fn read_diff(mut command: Command, patience: Duration) -> Result<(String, bool)> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let stdout = child.stdout.take().context("no output")?;
    let (send, done) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        let read = stdout.take(MAX_DIFF).read_to_end(&mut out);
        let _ = send.send(read.map(|_| out));
    });
    let Ok(read) = done.recv_timeout(patience) else {
        let _ = child.kill();
        let _ = child.wait();
        bail!("git did not answer within {} seconds", patience.as_secs());
    };
    let out = read.as_ref().map(Vec::as_slice).unwrap_or_default();
    let cut = out.len() as u64 == MAX_DIFF;
    if cut {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let out = read?;
    if !cut && !status.success() {
        bail!("git could not compare this folder.");
    }
    Ok((String::from_utf8_lossy(&out).into_owned(), cut))
}

/// The files with uncommitted work and their two letters, from `git status --porcelain -z`.
pub fn uncommitted(status: &[u8]) -> Vec<(&[u8], PathBuf)> {
    let mut entries = status.split(|b| *b == 0);
    let mut files = Vec::new();
    while let Some(entry) = entries.next() {
        let Some((state, path)) = entry.split_at_checked(3) else { continue };
        if state.iter().any(|b| b"RC".contains(b)) {
            // Followed by the path it had before, which can be shorter than any entry.
            entries.next();
        }
        files.push((&state[..2], bytes_to_path(path)));
    }
    files
}

/// How many files have uncommitted work, and the ones that `git diff` does not cover.
fn parse_status(out: &[u8], no_commits: bool) -> (usize, Vec<PathBuf>) {
    let mut count = 0;
    let mut new = Vec::new();
    for (state, path) in uncommitted(out) {
        // Worktrees of other agents, in a repository that does not ignore them.
        if state == b"??" && path.starts_with(".claude/worktrees") {
            continue;
        }
        count += 1;
        if state == b"??" || no_commits {
            new.push(path);
        }
    }
    (count, new)
}

#[cfg(unix)]
fn bytes_to_path(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(bytes).into()
}

#[cfg(not(unix))]
fn bytes_to_path(bytes: &[u8]) -> PathBuf {
    String::from_utf8_lossy(bytes).into_owned().into()
}

fn new_file(top: &Path, path: &Path) -> FileChange {
    let mut file = FileChange {
        path: transcript::clean(&path.to_string_lossy()),
        kind: Kind::Added,
        ..Default::default()
    };
    let full = top.join(path);
    // Never follow links, and never wait for a pipe.
    let kind = match fs::symlink_metadata(&full) {
        Ok(meta) => meta,
        Err(_) => return FileChange { note: Some("could not be read"), ..file },
    };
    if !kind.is_file() {
        let note = if kind.is_dir() { "another git repository" } else { "not a regular file" };
        return FileChange { note: Some(note), ..file };
    }
    if kind.len() > MAX_NEW_FILE {
        return FileChange { note: Some("too large to show"), ..file };
    }
    let mut content = Vec::new();
    if File::open(&full).and_then(|f| f.take(MAX_NEW_FILE).read_to_end(&mut content)).is_err() {
        file.note = Some("could not be read");
    } else if content.iter().take(8000).any(|b| *b == 0) {
        file.note = Some("binary file");
    } else if content.is_empty() {
        file.note = Some("empty file");
    } else {
        for (i, line) in String::from_utf8_lossy(&content).lines().enumerate() {
            file.added += 1;
            file.push(|| DiffLine::Added(i + 1, transcript::printable(line)));
        }
    }
    file
}

impl FileChange {
    fn push(&mut self, line: impl FnOnce() -> DiffLine) {
        if self.lines.len() < MAX_LINES {
            self.lines.push(line());
        } else {
            self.hidden += 1;
        }
    }
}

fn parse_diff(diff: &str) -> Vec<FileChange> {
    let mut files: Vec<FileChange> = Vec::new();
    // Inside the changed parts every line starts with a sign, so a removed line that
    // reads `-- a/file` cannot be taken for a header.
    let mut in_part = false;
    let mut number = 0;
    // Not `lines()`: a carriage return belongs to the content.
    for line in diff.split_terminator('\n') {
        if let Some(paths) = line.strip_prefix("diff --git ") {
            in_part = false;
            files.push(FileChange { path: same_path(paths), ..Default::default() });
            continue;
        }
        let Some(file) = files.last_mut() else { continue };
        if let Some(part) = line.strip_prefix("@@ ") {
            in_part = true;
            let (ranges, place) = part.split_once(" @@").unwrap_or((part, ""));
            let new = ranges.split_once('+').map_or("", |(_, new)| new);
            number = new.split(',').next().and_then(|n| n.parse().ok()).unwrap_or(0);
            file.push(|| DiffLine::Part(transcript::clean(place).trim().to_string()));
        } else if in_part {
            let content = || transcript::printable(line.get(1..).unwrap_or(""));
            match line.as_bytes().first() {
                Some(b'+') => {
                    file.added += 1;
                    file.push(|| DiffLine::Added(number, content()));
                    number += 1;
                }
                Some(b'-') => {
                    file.removed += 1;
                    file.push(|| DiffLine::Removed(content()));
                }
                Some(b' ') | None => {
                    file.push(|| DiffLine::Same(number, content()));
                    number += 1;
                }
                // "\ No newline at end of file"
                _ => {}
            }
        } else if line.starts_with("new file") {
            (file.kind, file.note) = (Kind::Added, Some("empty file"));
        } else if line.starts_with("deleted file") {
            (file.kind, file.note) = (Kind::Deleted, Some("empty file"));
        } else if line.starts_with("new mode") {
            file.note = Some("only its permissions changed");
        } else if let Some(from) = line.strip_prefix("rename from ") {
            (file.kind, file.from, file.note) =
                (Kind::Renamed, Some(transcript::clean(from)), Some("same content"));
        } else if let Some(to) = line.strip_prefix("rename to ") {
            file.path = transcript::clean(to);
        } else if line.starts_with("Binary files ") {
            file.note = Some("binary file");
        } else if let Some(path) = line.strip_prefix("--- a/").or_else(|| line.strip_prefix("+++ b/")) {
            // Git ends a path that has spaces with a tab.
            file.path = transcript::clean(path.trim_end_matches('\t'));
        }
    }
    for file in files.iter_mut().filter(|f| !f.lines.is_empty()) {
        file.note = None;
    }
    files
}

/// The path in `a/path b/path`, for changes that name it nowhere else.
fn same_path(paths: &str) -> String {
    let half = paths.get(..paths.len() / 2).unwrap_or(paths);
    transcript::clean(half.trim_start_matches('"').trim_end_matches('"').trim_start_matches("a/"))
}

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;
