//! Decides how to get back into a conversation without opening it twice.

use crate::agents::{self, Agent};
use crate::index::Session;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;

/// Finds out how to open a conversation, by its key in the list. Takes up to half a minute.
pub fn prepare(claude: &Path, key: &str, past: Option<&Session>) -> Result<Command> {
    // The list on screen can be seconds old.
    let agents = agents::list(claude)?;
    if let Some(agent) = agents.iter().find(|a| a.key() == key) {
        return attach(claude, agent);
    }
    let past = past.context("this agent is no longer there")?;
    let command = session(claude, past, &agents)?;
    Ok(in_background(claude, past)?.unwrap_or(command))
}

pub fn attach(claude: &Path, agent: &Agent) -> Result<Command> {
    let Some(id) = &agent.id else {
        let pid = agent.pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
        bail!("this session is open in another terminal{pid}");
    };
    let mut cmd = Command::new(claude);
    cmd.args(["attach", id]);
    Ok(cmd)
}

/// Attaches when the session is still listed as an agent, and resumes it otherwise.
pub fn session(claude: &Path, session: &Session, agents: &[Agent]) -> Result<Command> {
    let same = |a: &&Agent| a.session_id.as_deref() == Some(&session.id);
    if let Some(agent) = agents.iter().filter(same).max_by_key(|a| a.is_running())
        && (agent.is_running() || agent.id.is_some())
    {
        return attach(claude, agent);
    }
    if !Path::new(session.folder()).is_dir() {
        bail!("its directory no longer exists: {}", session.cwd);
    }
    let mut cmd = Command::new(claude);
    cmd.args(["--resume", &session.id]).current_dir(session.folder());
    Ok(cmd)
}

/// Makes a past session a background agent and attaches to it, so that leaving it returns to
/// dogwatch: `ctrl+z` in `claude --resume` would suspend both. Returns `None` when Claude Code
/// does not do it, for example in a folder it was not told to trust yet.
pub fn in_background(claude: &Path, session: &Session) -> Result<Option<Command>> {
    let mut cmd = Command::new(claude);
    cmd.args(["--bg", "--resume", &session.id]).current_dir(session.folder());
    if !agents::run(&mut cmd, agents::LIST_TIMEOUT)?.status.success() {
        return Ok(None);
    }
    let agents = agents::list(claude)?;
    let started = agents.iter().find(|a| a.id.is_some() && a.session_id.as_deref() == Some(&session.id));
    let agent = started.context("it runs in the background, but is not in the list of agents yet")?;
    attach(claude, agent).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn past(cwd: &str) -> Session {
        Session {
            row: 1,
            id: "s1".into(),
            cwd: cwd.into(),
            branch: String::new(),
            title: String::new(),
            updated_at: 0,
            tool: Default::default(),
        }
    }

    fn args(cmd: Command) -> Vec<String> {
        cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[cfg(unix)]
    #[test]
    fn reopens_in_the_background_when_claude_code_can() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude");
        let stub = |bg: &str| {
            let list = r#"[{"id":"b1","sessionId":"s1","cwd":"/","kind":"background"}]"#;
            let script = format!("#!/bin/sh\n[ \"$1\" = agents ] && echo '{list}' && exit\n{bg}\n");
            std::fs::write(&claude, script).unwrap();
            std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        stub(r#"[ "$*" = "--bg --resume s1" ]"#);
        assert_eq!(args(in_background(&claude, &past("/")).unwrap().unwrap()), ["attach", "b1"]);
        stub("echo 'Workspace not trusted' >&2; exit 1");
        assert!(in_background(&claude, &past("/")).unwrap().is_none());
    }

    #[test]
    fn resumes_attaches_or_refuses() {
        let claude = Path::new("claude");
        let mut agent = Agent { session_id: Some("s1".into()), pid: Some(4), ..Default::default() };
        assert_eq!(args(session(claude, &past("/"), &[]).unwrap()), ["--resume", "s1"]);
        assert!(session(claude, &past("/"), std::slice::from_ref(&agent)).is_err());
        agent.id = Some("bg1".into());
        assert_eq!(args(session(claude, &past("/"), &[agent]).unwrap()), ["attach", "bg1"]);
        assert!(session(claude, &past("/no/such/dir"), &[]).is_err());
        // Its worktree was removed, and the project is still there.
        let project = tempfile::tempdir().unwrap();
        let past = past(&format!("{}/.claude/worktrees/gone", project.path().display()));
        assert_eq!(session(claude, &past, &[]).unwrap().get_current_dir(), Some(project.path()));
    }
}
