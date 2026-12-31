//! Decides how to get back into a conversation without opening it twice.

use crate::agents::Agent;
use crate::index::Session;
use anyhow::{Result, bail};
use std::path::Path;
use std::process::Command;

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
    if !Path::new(&session.cwd).is_dir() {
        bail!("its directory no longer exists: {}", session.cwd);
    }
    let mut cmd = Command::new(claude);
    cmd.args(["--resume", &session.id]).current_dir(&session.cwd);
    Ok(cmd)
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
        }
    }

    fn args(cmd: Command) -> Vec<String> {
        cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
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
    }
}
