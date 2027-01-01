//! Messages that were pinned to find them again: a file with one on each line, as JSON.

use crate::index::{Index, Message};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// A pinned message, with its text, so that it outlives a conversation that gets deleted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub session: String,
    pub text: String,
    /// How many messages before it in the session say exactly the same. The ids in the index
    /// change when it is built again, and this does not.
    pub repeat: usize,
    /// Name and folder of the conversation.
    pub title: String,
    pub cwd: String,
    /// When it was pinned, in Unix milliseconds.
    pub at: i64,
}

impl Pin {
    /// Whether both are for the same message.
    pub fn same(&self, other: &Pin) -> bool {
        (&self.session, &self.text, self.repeat) == (&other.session, &other.text, other.repeat)
    }

    /// The message in the index, while the conversation is there.
    pub fn find(&self, index: &Index, session: i64) -> Result<Option<i64>> {
        Ok(index.same_text(session, &self.text)?.get(self.repeat).copied())
    }
}

/// In the data directory, because the cache directory can be emptied at any time.
pub fn default_path() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("dogwatch").join("pins.jsonl"))
}

/// The pinned messages, oldest pin first.
pub fn read(path: &Path) -> Result<Vec<Pin>> {
    let what = || format!("could not read {}", path.display());
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(what),
    };
    // Skipping a line that makes no sense would delete it with the next change.
    let lines = text.lines().filter(|l| !l.trim().is_empty());
    lines.map(|l| serde_json::from_str(l).with_context(what)).collect()
}

/// Adds a pin, unless it is there already. Returns the pins there are now.
pub fn add(path: &Path, pin: &Pin) -> Result<Vec<Pin>> {
    change(path, |pins| {
        if !pins.iter().any(|p| p.same(pin)) {
            pins.push(pin.clone());
        }
    })
}

/// Removes a pin. Returns the ones that are left.
pub fn remove(path: &Path, pin: &Pin) -> Result<Vec<Pin>> {
    change(path, |pins| pins.retain(|p| !p.same(pin)))
}

/// Reads the file again first, because another dogwatch may have changed it.
fn change(path: &Path, edit: impl FnOnce(&mut Vec<Pin>)) -> Result<Vec<Pin>> {
    // Writing replaces the file, which should not turn a link to it into a copy.
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut pins = read(path)?;
    edit(&mut pins);
    let lines = pins.iter().map(|p| Ok(serde_json::to_string(p)? + "\n"));
    let text = lines.collect::<Result<String>>()?;
    crate::archive::create_private_dir(path.parent().context("no folder for the pins")?)?;
    crate::archive::replace(path, |file| file.write_all(text.as_bytes()))?;
    Ok(pins)
}

/// Which of these messages are pinned, by their id.
pub fn among(pins: &[Pin], index: &Index, session: &str, row: i64, messages: &[Message]) -> Result<Vec<i64>> {
    let mut found = Vec::new();
    for pin in pins.iter().filter(|p| p.session == session) {
        found.extend(pin.find(index, row)?.filter(|id| messages.iter().any(|m| m.id == *id)));
    }
    Ok(found)
}
