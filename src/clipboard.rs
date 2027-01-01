//! Puts text on the clipboard of the computer you are sitting at.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use std::io::{self, Write};
use std::process::{Command, Stdio};

/// Copies with a command of the system. Returns whether one worked.
pub fn copy(text: &str) -> bool {
    let commands = commands(cfg!(target_os = "macos"), |name| std::env::var(name).unwrap_or_default());
    commands.iter().any(|command| run(command, text).is_ok_and(|done| done))
}

/// Asks the terminal to copy. It does not say whether it did, and some never do.
pub fn ask_terminal(out: &mut impl Write, text: &str) -> io::Result<()> {
    write!(out, "\x1b]52;c;{}\x07", BASE64_STANDARD.encode(text))?;
    out.flush()
}

fn commands(mac: bool, env: impl Fn(&str) -> String) -> Vec<&'static [&'static str]> {
    let has = |name: &str| !env(name).is_empty();
    let mut commands: Vec<&[&str]> = Vec::new();
    // Over SSH, the clipboard of this computer is not the one you use.
    if !has("SSH_CONNECTION") {
        if mac {
            commands.push(&["pbcopy"]);
        }
        if has("WAYLAND_DISPLAY") {
            commands.push(&["wl-copy"]);
        }
        if has("DISPLAY") {
            commands.extend([&["xclip", "-selection", "clipboard"][..], &["xsel", "--clipboard", "--input"]]);
        }
    }
    if has("TMUX") {
        // By default tmux only lets its own commands reach the terminal's clipboard.
        commands.push(&["tmux", "load-buffer", "-w", "-"]);
    }
    commands
}

fn run(command: &[&str], text: &str) -> io::Result<bool> {
    let mut child = Command::new(command[0])
        .args(&command[1..])
        // Without this, pbcopy garbles accents when the locale is not set.
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child.stdin.take().map_or(Ok(()), |mut input| input.write_all(text.as_bytes()));
    Ok(child.wait()?.success() && written.is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_clipboard_you_are_sitting_at() {
        let names = |mac, vars: &[&str]| -> Vec<&str> {
            let env = |name: &str| if vars.contains(&name) { "x".into() } else { String::new() };
            commands(mac, env).iter().map(|c| c[0]).collect()
        };
        assert_eq!(names(true, &["TMUX"]), ["pbcopy", "tmux"]);
        assert_eq!(names(false, &["WAYLAND_DISPLAY", "DISPLAY"]), ["wl-copy", "xclip", "xsel"]);
        assert!(names(true, &["SSH_CONNECTION", "DISPLAY"]).is_empty());
        assert_eq!(names(true, &["SSH_CONNECTION", "TMUX"]), ["tmux"]);
    }

    #[test]
    fn copies_accents_and_quotes_unchanged() {
        assert!(run(&["sh", "-c", "test \"$(cat)\" = 'día \"ñ\"'"], "día \"ñ\"").unwrap());
        assert!(run(&["/no/such/command"], "x").is_err());
        let mut out = Vec::new();
        ask_terminal(&mut out, "día").unwrap();
        assert_eq!(out, b"\x1b]52;c;ZMOtYQ==\x07");
    }
}
