//! Prompts kept to start agents with again: a text file with one on each line, so that it
//! can also be edited by hand.

use crate::transcript::clean;
use anyhow::{Context, Result};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// In the data directory, because the cache directory can be emptied at any time.
pub fn default_path() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("dogwatch").join("prompts.txt"))
}

/// The saved prompts, oldest first.
pub fn read(path: &Path) -> Result<Vec<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.lines().map(clean).filter(|p| !p.is_empty()).collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

/// Adds a prompt, unless it is there already. Returns the prompts there are now.
pub fn save(path: &Path, prompt: &str) -> Result<Vec<String>> {
    change(path, |prompts| {
        if !prompts.iter().any(|p| p == prompt) {
            prompts.push(prompt.to_string());
        }
    })
}

/// Removes a prompt. Returns the ones that are left.
pub fn forget(path: &Path, prompt: &str) -> Result<Vec<String>> {
    change(path, |prompts| prompts.retain(|p| p != prompt))
}

/// Reads the file again first, because another dogwatch or an editor may have changed it.
fn change(path: &Path, edit: impl FnOnce(&mut Vec<String>)) -> Result<Vec<String>> {
    // Writing replaces the file, which should not turn a link to it into a copy.
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut prompts = read(path)?;
    edit(&mut prompts);
    let text: String = prompts.iter().map(|p| format!("{p}\n")).collect();
    crate::archive::create_private_dir(path.parent().context("no folder for the prompts")?)?;
    crate::archive::replace(path, |file| file.write_all(text.as_bytes()))?;
    Ok(prompts)
}
