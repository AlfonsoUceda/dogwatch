//! Agents of Codex. Its terminals share one program in the background, the daemon, which goes on
//! when they close. It takes requests as JSON over a WebSocket on a socket file that only the same
//! user can open.
//!
//! Each look at the agents is a connection of its own. Joining an agent that waits makes the
//! daemon repeat what it asks, and leaving again changes nothing. Looking never starts the daemon.

use crate::agents::{self, Agent};
use crate::modes::Mode;
use crate::opencode::wait_for;
use crate::reply::{Decision, From, Request};
use crate::skills::{Skill, one_line};
use crate::tool::{KEPT, Tool};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the daemon may take for an answer. It usually takes a few milliseconds.
const PATIENCE: Duration = Duration::from_secs(8);
/// How long it may take to repeat what an agent asks.
const ASKS: Duration = Duration::from_secs(2);
/// The first start of the daemon copies the program.
const START_PATIENCE: Duration = Duration::from_secs(60);

/// How an agent that finished ended, and why it failed. The list does not say so, and asking
/// again each time is not needed.
type Ended = (&'static str, Option<String>);

#[derive(Debug, Clone, Default)]
pub struct Codex {
    pub program: PathBuf,
    /// Its folder. `None` leaves Codex alone.
    pub home: Option<PathBuf>,
    /// By the id and the time of the last change.
    ended: Arc<Mutex<HashMap<(String, i64), Ended>>>,
}

/// Where Codex keeps its files.
pub fn default_home() -> Option<PathBuf> {
    let home = std::env::var_os("CODEX_HOME").filter(|d| !d.is_empty()).map(PathBuf::from);
    home.or_else(|| Some(dirs::home_dir()?.join(".codex")))
}

impl Codex {
    pub fn new(program: PathBuf, home: Option<PathBuf>) -> Codex {
        Codex { program, home, ended: Arc::default() }
    }

    pub fn is_on(&self) -> bool {
        self.home.is_some()
    }

    /// A connection to the daemon, if it runs.
    fn running(&self) -> Result<Option<Daemon>> {
        let Some(home) = &self.home else { return Ok(None) };
        Daemon::open(&home.join("app-server-control/app-server-control.sock"))
    }

    /// A connection to the daemon, which starts if it has to.
    fn daemon(&self) -> Result<Daemon> {
        if let Some(daemon) = self.running()? {
            return Ok(daemon);
        }
        let mut start = Command::new(&self.program);
        let out = agents::run(start.args(["app-server", "daemon", "start"]), START_PATIENCE)
            .with_context(|| format!("could not run {}", self.program.display()))?;
        if !out.status.success() {
            bail!("the daemon of Codex did not start: {}", agents::first_line(&out.stderr));
        }
        self.running()?.context("the daemon of Codex did not start")
    }

    pub fn list(&self) -> Result<Vec<Agent>> {
        let Some(mut daemon) = self.running()? else { return Ok(Vec::new()) };
        let kinds =
            ["cli", "vscode", "exec", "appServer", "subAgent", "subAgentThreadSpawn", "subAgentOther"];
        let listed =
            daemon.ask("thread/list", json!({"limit": 100, "archived": false, "sourceKinds": kinds}))?;
        let threads = listed["data"].as_array().context("it gave an unexpected answer")?;
        let now = chrono::Utc::now().timestamp_millis();
        let mut agents: Vec<Agent> = Vec::new();
        let mut ended = self.ended.lock().map(|e| e.clone()).unwrap_or_default();
        let mut still = HashMap::new();
        for thread in threads.iter().filter(|t| t["parentThreadId"].is_null() && t["ephemeral"] != true) {
            let (status, updated) = (&thread["status"], seconds(&thread["updatedAt"]));
            let at_work = status["type"] == "active";
            if !at_work && now - updated > KEPT {
                continue;
            }
            let id = text(&thread["id"]);
            let mut agent = agent(thread);
            if !at_work {
                let key = (id.clone(), updated);
                let end = match ended.remove(&key) {
                    Some(end) => end,
                    None => daemon.how_it_ended(&id)?,
                };
                (agent.state, agent.problem) = (Some(end.0.into()), end.1.clone());
                still.insert(key, end);
            } else if waits(thread) {
                wait_for(&mut agent, daemon.join(&id, &id)?);
            }
            agents.push(agent);
        }
        // What a subagent asks is asked by the agent that it works for.
        for child in threads.iter().filter(|t| waits(t) && !t["parentThreadId"].is_null()) {
            let mut root = child;
            while let Some(parent) = threads.iter().find(|t| t["id"] == root["parentThreadId"]) {
                root = parent;
            }
            let root = text(&root["id"]);
            let waiting = agents.iter_mut().find(|a| a.id.as_ref() == Some(&root) && a.request.is_none());
            if let Some(agent) = waiting {
                wait_for(agent, daemon.join(&root, &text(&child["id"]))?);
            }
        }
        if let Ok(mut ended) = self.ended.lock() {
            *ended = still;
        }
        Ok(agents)
    }

    pub fn start(&self, folder: &str, prompt: &str) -> Result<String> {
        let mut daemon = self.daemon()?;
        let started = daemon.ask("thread/start", json!({"cwd": folder}))?;
        let id = started["thread"]["id"].as_str().context("it did not say which agent it started")?;
        daemon.prompt(id, folder, prompt)?;
        Ok(id.into())
    }

    pub fn send(&self, id: &str, prompt: &str) -> Result<()> {
        let mut daemon = self.daemon()?;
        let joined = daemon.ask("thread/resume", json!({"threadId": id, "excludeTurns": true}))?;
        daemon.prompt(id, joined["cwd"].as_str().unwrap_or_default(), prompt)
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        let mut daemon = self.running()?.context("its daemon is not running")?;
        let turn = daemon.last_turn(id)?;
        if turn["status"] != "inProgress" {
            bail!("it was not working any more");
        }
        daemon.ask("thread/resume", json!({"threadId": id, "excludeTurns": true}))?;
        daemon.ask("turn/interrupt", json!({"threadId": id, "turnId": turn["id"]})).map(drop)
    }

    pub fn archive(&self, id: &str, archived: bool) -> Result<()> {
        let mut daemon = self.daemon()?;
        if archived {
            return daemon.ask("thread/archive", json!({"threadId": id})).map(drop);
        }
        // It fails for one that is not archived, and then there is nothing to do.
        let _ = daemon.ask("thread/unarchive", json!({"threadId": id}));
        Ok(())
    }

    pub fn switch(&self, id: &str, to: Mode) -> Result<()> {
        let mut daemon = self.daemon()?;
        let joined = daemon.ask("thread/resume", json!({"threadId": id, "excludeTurns": true}))?;
        let mode = if to == Mode::Plan { "plan" } else { "default" };
        let settings = json!({"model": joined["model"], "reasoning_effort": joined["reasoningEffort"]});
        let mode = json!({"mode": mode, "settings": settings});
        daemon.ask("thread/settings/update", json!({"threadId": id, "collaborationMode": mode})).map(drop)
    }

    /// The agent works in the other folder from its next turn on.
    pub fn move_to(&self, id: &str, folder: &str) -> Result<()> {
        let mut daemon = self.daemon()?;
        daemon.ask("thread/resume", json!({"threadId": id, "excludeTurns": true}))?;
        daemon.ask("thread/settings/update", json!({"threadId": id, "cwd": folder})).map(drop)
    }

    pub fn answer(&self, request: &Request, decision: &Decision) -> Result<()> {
        let From::Codex { thread, turn, item, .. } = &request.from else {
            bail!("this is not a request of Codex");
        };
        let mut daemon = self.running()?.context("its daemon is not running")?;
        let over = "it was already answered, or the agent moved on";
        let Ok(now) = daemon.join(&request.session_id, thread)? else { bail!(over) };
        let From::Codex { number, item: same, keys, .. } = &now.from else { bail!(over) };
        // Only what was on screen may be allowed.
        if same != item || now.tool_input != request.tool_input {
            bail!(over);
        }
        let permissions = now.tool_name == "permissions";
        let result = match decision {
            Decision::Allow if permissions => json!({"permissions": now.tool_input["permissions"]}),
            Decision::Allow => json!({"decision": "accept"}),
            Decision::Deny(_) if permissions => json!({"permissions": {}}),
            Decision::Deny(_) => json!({"decision": "decline"}),
            Decision::Answers(answers) => {
                let of = |(key, given): (&String, &Vec<String>)| (key.clone(), json!({"answers": given}));
                let answers: serde_json::Map<String, Value> = keys.iter().zip(answers).map(of).collect();
                json!({"answers": answers})
            }
        };
        daemon.send(&json!({"id": number, "result": result}))?;
        daemon
            .wait(PATIENCE, |said| {
                (said["method"] == "serverRequest/resolved" && said["params"]["requestId"] == *number)
                    .then_some(())
            })?
            .context("the agent did not take it")?;
        // Codex has no field for a reason, so it goes after it as a message.
        if let Decision::Deny(Some(why)) = decision {
            let input = json!([{"type": "text", "text": why}]);
            let steer = json!({"threadId": thread, "expectedTurnId": turn, "input": input});
            if daemon.ask("turn/steer", steer).is_err() {
                daemon.ask("turn/start", json!({"threadId": thread, "input": input}))?;
            }
        }
        Ok(())
    }

    pub fn skills(&self, project: &Path) -> Result<Vec<Skill>> {
        let skills = self.daemon()?.skills(&project.to_string_lossy())?;
        let skill = |s: &Value| Skill {
            name: text(&s["name"]),
            description: one_line(s["description"].as_str().unwrap_or_default()),
            builtin: s["scope"] == "system",
            ..Default::default()
        };
        let mut skills: Vec<Skill> = skills.iter().map(skill).collect();
        skills.sort_by_key(|s| s.builtin);
        Ok(skills)
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// A time in seconds, as the milliseconds that dogwatch uses.
fn seconds(value: &Value) -> i64 {
    value.as_i64().unwrap_or(0) * 1000
}

fn waits(thread: &Value) -> bool {
    let flags = thread["status"]["activeFlags"].as_array().into_iter().flatten();
    flags.filter_map(Value::as_str).any(|flag| flag.starts_with("waitingOn"))
}

fn agent(thread: &Value) -> Agent {
    let id = text(&thread["id"]);
    let name = thread["name"].as_str().or_else(|| thread["preview"].as_str()).map(one_line);
    Agent {
        tool: Tool::Codex,
        session_id: Some(id.clone()),
        id: Some(id),
        name: name.filter(|n| !n.is_empty()),
        cwd: text(&thread["cwd"]),
        kind: Tool::Codex.name().into(),
        state: Some("working".into()),
        started_at: seconds(&thread["createdAt"]),
        ..Default::default()
    }
}

/// What the daemon asks its clients, in the words of `reply::describe`. `started` are the calls
/// that began, because a question about files does not say what would change in them.
fn request(root: &str, folder: &Value, asked: &Value, started: &[Value]) -> Option<Request> {
    let params = &asked["params"];
    let mut keys = Vec::new();
    let (call, name, input) = match asked["method"].as_str()? {
        "item/commandExecution/requestApproval" => {
            let mut input = json!({"command": command(params["command"].as_str().unwrap_or_default())});
            input["description"] = params["reason"].clone();
            let mut rest = params.as_object()?.clone();
            // All that is left is part of what you allow. These only identify it, or offer more.
            rest.retain(|name, value| {
                let known =
                    ["command", "reason", "threadId", "turnId", "itemId", "approvalId", "startedAtMs"];
                let more = ["availableDecisions", "commandActions", "environmentId"];
                !value.is_null()
                    && !known.contains(&name.as_str())
                    && !more.contains(&name.as_str())
                    && !name.starts_with("proposed")
                    && !(name == "kind" && value == "command")
            });
            // The folder matters when it is not the one of the agent, which is on screen already.
            rest.retain(|name, value| !(name == "cwd" && value == folder));
            input.as_object_mut()?.append(&mut rest);
            ("shell", "Bash", input)
        }
        "item/fileChange/requestApproval" => {
            let call = started.iter().rev().find(|item| item["id"] == params["itemId"])?;
            let changes = call["changes"].as_array()?;
            let files: Vec<&Value> = changes.iter().map(|c| &c["path"]).collect();
            let diff: Vec<String> = changes.iter().map(change).collect();
            let mut input = json!({"files": files, "diff": diff.join("\n"), "description": params["reason"]});
            if !params["grantRoot"].is_null() {
                input["and all later changes in"] = params["grantRoot"].clone();
            }
            ("apply_patch", "Patch", input)
        }
        "item/permissions/requestApproval" => {
            let input = json!({"permissions": params["permissions"], "cwd": params["cwd"], "description": params["reason"]});
            ("permissions", "permissions", input)
        }
        "item/tool/requestUserInput" => {
            let mut questions = Vec::new();
            for question in params["questions"].as_array()? {
                // What you type is on screen, and a password should not be.
                if question["isSecret"] == true {
                    return None;
                }
                keys.push(text(&question["id"]));
                let options = question["options"].as_array().cloned().unwrap_or_default();
                questions.push(json!({"question": question["question"], "options": options}));
            }
            ("request_user_input", "AskUserQuestion", json!({"questions": questions}))
        }
        _ => return None,
    };
    let from = From::Codex {
        thread: text(&params["threadId"]),
        turn: text(&params["turnId"]),
        item: format!("{} {}", text(&params["itemId"]), text(&params["approvalId"])),
        number: asked["id"].clone(),
        keys,
    };
    Some(Request::new(root, from, call, name, input))
}

/// The command without the shell around it, if it is that simple.
fn command(whole: &str) -> String {
    let inner = ["bash", "zsh", "sh"].iter().find_map(|shell| {
        let (before, rest) = whole.split_once(&format!("{shell} -lc "))?;
        let plain = before.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
        let inner = rest.strip_prefix('\'')?.strip_suffix('\'')?;
        (plain && (before.is_empty() || before.ends_with('/')) && !inner.contains('\'')).then_some(inner)
    });
    inner.unwrap_or(whole).to_string()
}

/// What changes in a file. A new file comes without the signs of a diff.
fn change(change: &Value) -> String {
    let (path, diff) = (text(&change["path"]), text(&change["diff"]));
    let signed = |sign: char| diff.lines().map(|l| format!("{sign}{l}\n")).collect::<String>();
    match change["kind"]["type"].as_str() {
        Some("add") => format!("+++ {path}\n{}", signed('+')),
        Some("delete") => format!("--- {path}\n{}", signed('-')),
        _ => match change["kind"]["move_path"].as_str() {
            Some(to) => format!("--- {path}\n+++ {to}\n{diff}"),
            None => format!("--- {path}\n{diff}"),
        },
    }
}

/// A connection to the daemon.
struct Daemon {
    #[cfg(unix)]
    socket: tungstenite::WebSocket<std::os::unix::net::UnixStream>,
    last: i64,
    /// What came while waiting for something else.
    early: VecDeque<Value>,
}

#[cfg(unix)]
impl Daemon {
    fn open(path: &Path) -> Result<Option<Daemon>> {
        use std::os::unix::net::UnixStream;
        let stream = match UnixStream::connect(path) {
            // Its file stays when the daemon was killed.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                return Ok(None);
            }
            // The system refuses a long path before it looks, and no daemon can listen there.
            Err(e) if e.kind() == ErrorKind::InvalidInput && !path.exists() => return Ok(None),
            stream => stream.context("could not reach its daemon")?,
        };
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        let limits = tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(256 << 20))
            .max_frame_size(Some(256 << 20));
        let (socket, _) = tungstenite::client::client_with_config("ws://localhost/", stream, Some(limits))
            .map_err(|e| anyhow::anyhow!("its daemon gave an unexpected answer: {e}"))?;
        let mut daemon = Daemon { socket, last: 0, early: VecDeque::new() };
        let me = json!({"name": "dogwatch", "version": env!("CARGO_PKG_VERSION")});
        daemon.ask("initialize", json!({"clientInfo": me, "capabilities": {"experimentalApi": true}}))?;
        daemon.send(&json!({"method": "initialized"}))?;
        Ok(Some(daemon))
    }

    fn send(&mut self, message: &Value) -> Result<()> {
        Ok(self.socket.send(tungstenite::Message::text(message.to_string()))?)
    }

    /// The next message, or `None` when none came in time.
    fn receive(&mut self, until: Instant) -> Result<Option<Value>> {
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.socket.get_ref().set_read_timeout(Some(left))?;
            match self.socket.read() {
                Ok(tungstenite::Message::Text(text)) => return Ok(Some(serde_json::from_str(&text)?)),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(e).context("its daemon ended the connection"),
            }
        }
    }
}

#[cfg(not(unix))]
impl Daemon {
    fn open(_: &Path) -> Result<Option<Daemon>> {
        Ok(None)
    }

    fn send(&mut self, _: &Value) -> Result<()> {
        bail!("dogwatch cannot talk to Codex on this system")
    }

    fn receive(&mut self, _: Instant) -> Result<Option<Value>> {
        Ok(None)
    }
}

impl Daemon {
    fn ask(&mut self, method: &str, params: Value) -> Result<Value> {
        self.last += 1;
        let id = self.last;
        self.send(&json!({"id": id, "method": method, "params": params}))?;
        let until = Instant::now() + PATIENCE;
        while let Some(mut said) = self.receive(until)? {
            if said["id"] != id || !said["method"].is_null() {
                self.early.push_back(said);
            } else if let Some(why) = said["error"]["message"].as_str() {
                bail!("{}", one_line(why));
            } else {
                return Ok(said["result"].take());
            }
        }
        bail!("it did not answer within {} seconds", PATIENCE.as_secs())
    }

    /// The first thing that fits among what came, and what comes within this time.
    fn wait<T>(
        &mut self,
        patience: Duration,
        mut fits: impl FnMut(&Value) -> Option<T>,
    ) -> Result<Option<T>> {
        let until = Instant::now() + patience;
        loop {
            let next = match self.early.pop_front() {
                Some(said) => said,
                None => match self.receive(until)? {
                    Some(said) => said,
                    None => return Ok(None),
                },
            };
            if let Some(found) = fits(&next) {
                return Ok(Some(found));
            }
        }
    }

    /// Joins an agent that waits, to hear what it asks. `Err` is for what only Codex can show.
    fn join(&mut self, root: &str, thread: &str) -> Result<Result<Request, &'static str>> {
        let joined = self.ask("thread/resume", json!({"threadId": thread, "excludeTurns": true}))?;
        let mut started = Vec::new();
        let asked = self.wait(ASKS, |said| {
            if said["method"] == "item/started" {
                started.push(said["params"]["item"].clone());
            }
            (!said["id"].is_null() && said["params"]["threadId"] == *thread).then(|| said.clone())
        })?;
        Ok(asked.and_then(|asked| request(root, &joined["cwd"], &asked, &started)).ok_or("something else"))
    }

    fn last_turn(&mut self, id: &str) -> Result<Value> {
        let turns =
            self.ask("thread/turns/list", json!({"threadId": id, "limit": 1, "sortDirection": "desc"}))?;
        Ok(turns["data"][0].clone())
    }

    fn how_it_ended(&mut self, id: &str) -> Result<Ended> {
        let turn = self.last_turn(id)?;
        Ok(match turn["status"].as_str() {
            Some("failed") => ("failed", turn["error"]["message"].as_str().map(reason)),
            Some("interrupted") => ("stopped", None),
            _ => ("done", None),
        })
    }

    fn skills(&mut self, folder: &str) -> Result<Vec<Value>> {
        let listed = self.ask("skills/list", json!({"cwds": [folder], "forceReload": true}))?;
        let mut skills = listed["data"][0]["skills"].as_array().cloned().unwrap_or_default();
        skills.retain(|s| s["enabled"] != false);
        Ok(skills)
    }

    /// Gives an agent its next message. Codex starts the name of a skill with a dollar sign.
    fn prompt(&mut self, id: &str, folder: &str, prompt: &str) -> Result<()> {
        let mut input = json!([{"type": "text", "text": prompt}]);
        if let Some(line) = prompt.strip_prefix('/') {
            let name = line.split_whitespace().next().unwrap_or_default();
            if let Some(skill) = self.skills(folder)?.iter().find(|s| s["name"] == name) {
                let skill = json!({"type": "skill", "name": name, "path": skill["path"]});
                input = json!([{"type": "text", "text": format!("${line}")}, skill]);
            }
        }
        self.ask("turn/start", json!({"threadId": id, "input": input})).map(drop)
    }
}

/// An error, which can hold the whole answer of the model.
fn reason(message: &str) -> String {
    let inner = serde_json::from_str::<Value>(message).ok();
    let inner = inner.as_ref().and_then(|v| v["error"]["message"].as_str());
    one_line(inner.unwrap_or(message))
}

#[cfg(all(test, unix))]
#[path = "codex_tests.rs"]
mod tests;
