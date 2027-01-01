//! Optional copies of the transcripts, so that sessions outlive Claude Code's clean-up.
//! Unlike the index this is not a cache: for an old session it can be the only copy left.

use anyhow::{Context, Result};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A transcript is copied once it has been quiet for this long, not after every message.
const QUIET: Duration = Duration::from_secs(10 * 60);
/// Some file systems round modification times. Shorter than `QUIET`, so that a
/// transcript that grows after it was copied is always noticed.
const ROUNDING: Duration = Duration::from_secs(60);

/// `<root>/<project folder>/<session>.jsonl.gz`, next to a marker file while it is on.
#[derive(Clone)]
pub struct Archive {
    pub root: PathBuf,
    projects: PathBuf,
}

/// What the history screen says about the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub on: bool,
    pub sessions: usize,
    pub bytes: u64,
    /// `None` until the folder exists.
    pub root: Option<PathBuf>,
}

/// In the data directory, because system clean-ups may empty the cache directory.
pub fn default_root(projects: &Path) -> Result<PathBuf> {
    let dir = dirs::data_dir().context("no data directory for this user")?;
    let name = crate::index::folder_name(&projects.to_string_lossy());
    Ok(dir.join("dogwatch").join("archive").join(name))
}

impl Archive {
    pub fn new(root: PathBuf, projects: &Path) -> Archive {
        Archive { root, projects: projects.to_path_buf() }
    }

    fn marker(&self) -> PathBuf {
        self.root.join(".on")
    }

    pub fn is_on(&self) -> bool {
        self.marker().exists()
    }

    pub fn turn_on(&self) -> Result<()> {
        create_private_dir(&self.root)?;
        create_private(&self.marker())?;
        Ok(())
    }

    /// Stops saving. What was saved stays.
    pub fn turn_off(&self) -> Result<()> {
        match fs::remove_file(self.marker()) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e).context("could not turn off the archive"),
            _ => Ok(()),
        }
    }

    /// Where the copy of a transcript goes.
    fn copy_of(&self, transcript: &Path) -> Result<PathBuf> {
        let inside = transcript.strip_prefix(&self.projects).context("not a transcript of this archive")?;
        Ok(self.root.join(inside).with_extension("jsonl.gz"))
    }

    /// Copies a transcript, unless it is still in use or its copy is up to date.
    pub fn save(&self, transcript: &Path) -> Result<()> {
        let copy = self.copy_of(transcript)?;
        let mut from = File::open(transcript)?;
        let modified = from.metadata()?.modified()?;
        if SystemTime::now().duration_since(modified).is_ok_and(|quiet| quiet < QUIET) {
            return Ok(());
        }
        if fs::metadata(&copy).and_then(|m| m.modified()).is_ok_and(|saved| modified <= saved + ROUNDING) {
            return Ok(());
        }
        create_private_dir(copy.parent().context("no archive folder")?)?;
        replace(&copy, |to| {
            let mut gz = GzEncoder::new(to, Compression::default());
            io::copy(&mut from, &mut gz)?;
            gz.finish()?.set_modified(modified)
        })
    }

    /// The transcripts that have a copy, named by where Claude Code keeps or kept them.
    pub fn list(&self) -> Result<Vec<PathBuf>> {
        let copies = crate::index::files(&self.root, "gz")?;
        let original = |copy: &PathBuf| {
            let inside = copy.strip_prefix(&self.root).ok()?.with_extension("");
            (inside.extension()? == "jsonl").then(|| self.projects.join(inside))
        };
        Ok(copies.iter().filter_map(original).collect())
    }

    pub fn read(&self, transcript: &Path) -> Result<impl Read + use<>> {
        Ok(GzDecoder::new(File::open(self.copy_of(transcript)?)?))
    }

    /// Puts a deleted transcript back where Claude Code can resume it.
    pub fn restore(&self, transcript: &Path) -> Result<()> {
        if transcript.exists() {
            return Ok(());
        }
        let mut copy =
            self.read(transcript).context("its transcript was deleted and is not in the archive")?;
        fs::create_dir_all(transcript.parent().context("no project folder")?)?;
        // The new file counts as just used, so Claude Code does not clean it up right away.
        replace(transcript, |to| io::copy(&mut copy, to).map(|_| ()))
    }

    /// How many of its sessions Claude Code no longer has.
    pub fn only_copies(&self) -> Result<usize> {
        Ok(self.list()?.iter().filter(|transcript| !transcript.exists()).count())
    }

    /// Deletes every copy. Takes away the folders too, unless they hold something else.
    pub fn delete_copies(&self) -> Result<()> {
        // A dogwatch that was stopped while it saved can have left part of a copy.
        for extension in ["gz", "tmp"] {
            for copy in crate::index::files(&self.root, extension)? {
                match fs::remove_file(&copy) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        return Err(e).with_context(|| format!("could not delete {}", copy.display()));
                    }
                    _ => {}
                }
            }
        }
        for folder in fs::read_dir(&self.root).into_iter().flatten().flatten() {
            let _ = fs::remove_dir(folder.path());
        }
        let _ = fs::remove_dir(&self.root);
        Ok(())
    }

    /// How many sessions it holds, and their size in bytes.
    pub fn size(&self) -> Result<(usize, u64)> {
        let copies = crate::index::files(&self.root, "gz")?;
        Ok((copies.len(), copies.iter().filter_map(|c| fs::metadata(c).ok()).map(|m| m.len()).sum()))
    }

    pub fn summary(&self) -> Result<Summary> {
        let (sessions, bytes) = self.size()?;
        let root = self.root.exists().then(|| self.root.clone());
        Ok(Summary { on: self.is_on(), sessions, bytes, root })
    }
}

/// Writes a file next to its destination and then moves it there, so that a crash or a
/// full disk never leaves half a transcript.
pub fn replace(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let done = create_private(&temporary).and_then(|mut file| {
        file.set_len(0)?;
        write(&mut file)?;
        file.flush()?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    });
    if done.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    done.with_context(|| format!("could not write {}", path.display()))
}

/// Transcripts can hold secrets, so files with their text are readable by the owner only.
pub fn create_private(path: &Path) -> io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub fn create_private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).with_context(|| format!("could not create {}", path.display()))
}
