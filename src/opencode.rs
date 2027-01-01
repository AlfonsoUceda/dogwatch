//! Agents of OpenCode 2. All its terminals share one server in the background, which goes on when
//! they close, and answers requests over HTTP. It writes its address and password to a file for
//! the programs of the same user.
//!
//! Looking at the agents never starts that server: without it, none of them is at work.

use crate::agents::{self, Agent};
use crate::modes::Mode;
use crate::reply::{Decision, From, Request};
use crate::skills::{Skill, one_line};
use crate::tool::{KEPT, Tool};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

/// How long the server may take for an answer. It usually takes a few milliseconds.
const PATIENCE: Duration = Duration::from_secs(8);
/// Its first request for a folder can load plugins.
const START_PATIENCE: Duration = Duration::from_secs(30);
/// A page of a conversation can hold the output of many tools.
const MOST_BYTES: u64 = 256 << 20;
/// How deep the subagents of subagents are followed.
const MOST_PARENTS: usize = 5;

#[derive(Debug, Clone, Default)]
pub struct OpenCode {
    pub program: PathBuf,
    /// The file in which the server says where it is. `None` leaves OpenCode alone.
    pub service: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Service {
    url: String,
    password: String,
}

/// A server that is running.
pub struct Server {
    url: String,
    key: String,
}

/// The server is not there, although its file is.
#[derive(Debug)]
struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("its background service is not running")
    }
}

impl std::error::Error for Gone {}

/// Where OpenCode keeps that file.
pub fn default_service() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()).map(PathBuf::from);
    let state = state.or_else(|| Some(dirs::home_dir()?.join(".local/state")))?;
    Some(state.join("opencode/service.json"))
}

impl Server {
    fn open(file: &Path) -> Result<Option<Server>> {
        let text = match fs::read(file) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            text => text.with_context(|| format!("could not read {}", file.display()))?,
        };
        let Service { url, password } = serde_json::from_slice(&text).context("unexpected service file")?;
        // The password must not leave this computer.
        let url = url.trim_end_matches('/').replace("//0.0.0.0", "//127.0.0.1");
        let host = url.strip_prefix("http://").unwrap_or_default();
        if !["127.0.0.1:", "localhost:", "[::1]:"].iter().any(|own| host.starts_with(own)) {
            bail!("its background service is not on this computer");
        }
        let key = base64::engine::general_purpose::STANDARD.encode(format!("opencode:{password}"));
        Ok(Some(Server { url, key: format!("Basic {key}") }))
    }

    /// Sends a request, and returns the answer.
    fn ask(&self, method: &str, path: &str, body: Option<Value>, patience: Duration) -> Result<Value> {
        let config = ureq::Agent::config_builder()
            // A proxy is for other computers.
            .proxy(None)
            .timeout_global(Some(patience))
            .http_status_as_error(false)
            .build();
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.url))
            .header("authorization", &self.key)
            .header("content-type", "application/json")
            .body(body.map(|b| b.to_string()).unwrap_or_default())?;
        let mut answer = match ureq::Agent::from(config).run(request) {
            Err(ureq::Error::Io(e)) if e.kind() == ErrorKind::ConnectionRefused => bail!(Gone),
            Err(ureq::Error::ConnectionFailed) => bail!(Gone),
            Err(ureq::Error::Timeout(_)) => bail!("it did not answer within {} seconds", patience.as_secs()),
            answer => answer?,
        };
        let text = answer.body_mut().with_config().limit(MOST_BYTES).read_to_vec()?;
        let said: Value = serde_json::from_slice(&text).unwrap_or_default();
        if !answer.status().is_success() {
            let why = said["message"].as_str().or_else(|| said["error"]["message"].as_str());
            bail!("{}", why.map_or_else(|| format!("it answered {}", answer.status()), one_line));
        }
        Ok(said)
    }

    pub fn get(&self, path: &str) -> Result<Value> {
        self.ask("GET", path, None, PATIENCE)
    }

    fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.ask("POST", path, Some(body), START_PATIENCE)
    }

    fn session(&self, id: &str) -> Result<Value> {
        Ok(self.get(&format!("/api/session/{}", encoded(id)))?["data"].take())
    }

    /// What a session asks, and whether it is something that only OpenCode can show.
    fn request(&self, root: &str, session: &str) -> Result<Option<Result<Request, &'static str>>> {
        let path = format!("/api/session/{}", encoded(session));
        if let Some(asked) = self.get(&format!("{path}/permission"))?["data"].get(0) {
            let call = &asked["source"];
            let message = call["messageID"].as_str().map(|id| format!("{path}/message/{}", encoded(id)));
            // The request itself only names what it is about. The call has all of it.
            let message = message.map(|path| self.get(&path)).transpose()?.unwrap_or_default();
            return Ok(Some(Ok(permission(root, session, asked, &message["data"]))));
        }
        let forms = self.get(&format!("{path}/form"))?;
        Ok(forms["data"].get(0).map(|form| question(root, session, form).ok_or("input needed")))
    }

    /// The session that a subagent works for, or the session itself.
    fn root(&self, id: &str) -> Result<String> {
        let mut id = id.to_string();
        for _ in 0..MOST_PARENTS {
            match self.session(&id)?["parentID"].as_str() {
                Some(parent) => id = parent.into(),
                None => break,
            }
        }
        Ok(id)
    }

    fn why_it_failed(&self, id: &str) -> Option<String> {
        let last = self.get(&format!("/api/session/{}/message?limit=5", encoded(id))).ok()?;
        let errors = last["data"].as_array()?.iter().filter_map(|m| m["error"]["message"].as_str());
        errors.map(one_line).next()
    }
}

/// A request in the words of `reply::describe`, with everything that the call says.
fn permission(root: &str, session: &str, asked: &Value, message: &Value) -> Request {
    let action = asked["action"].as_str().unwrap_or("permission");
    let parts = message["content"].as_array();
    let call = parts.and_then(|parts| parts.iter().find(|p| p["id"] == asked["source"]["id"]));
    let tool = call.and_then(|c| c["name"].as_str()).unwrap_or(action).to_string();
    let mut input = call.map(|c| c["state"]["input"].clone()).filter(Value::is_object).unwrap_or(json!({}));
    let patches = asked["metadata"]["files"].as_array();
    let patches: Vec<&str> =
        patches.into_iter().flatten().filter_map(|f| f["patch"].as_str().map(without_title)).collect();
    let (name, own) = match tool.as_str() {
        "shell" | "bash" if input["command"].is_string() => ("Bash", "shell"),
        "write" | "edit" | "patch" | "multiedit" if !patches.is_empty() => {
            let files: Vec<&str> =
                asked["resources"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            input = json!({"files": files, "diff": patches.join("\n")});
            ("Patch", "edit")
        }
        other => (other, other),
    };
    let name = name.to_string();
    // Another reason to ask, such as a folder outside the project, is not in the call. Without the
    // call there is only this to go by.
    if call.is_none() || action != own && !(own == "shell" && action == "bash") {
        input["asks for"] = json!({"permission": action, "for": asked["resources"]});
    }
    let from = From::OpenCode { session: session.into(), id: text(&asked["id"]), keys: Vec::new() };
    Request::new(root, from, &tool, &name, input)
}

/// A patch without the line with the file name above it, which the next lines repeat.
fn without_title(patch: &str) -> &str {
    let rest = patch.strip_prefix("Index: ").and_then(|rest| rest.split_once('\n'));
    let rest = rest.map(|(_, rest)| rest.trim_start_matches('='));
    rest.and_then(|rest| rest.strip_prefix('\n')).filter(|rest| rest.starts_with("--- ")).unwrap_or(patch)
}

/// A form as questions, or `None` when it has something else than choices.
fn question(root: &str, session: &str, form: &Value) -> Option<Request> {
    let fields = form["fields"].as_array()?;
    let mut keys = Vec::new();
    let mut questions = Vec::new();
    for field in fields {
        let several = match field["type"].as_str()? {
            "string" => false,
            "multiselect" => true,
            _ => return None,
        };
        // Such a field depends on the answer to another one.
        if field["when"].is_array() || field["hidden"] == true {
            return None;
        }
        keys.push((text(&field["key"]), several));
        let words = field["description"].as_str().or_else(|| field["title"].as_str())?;
        let options = field["options"].as_array().cloned().unwrap_or_default();
        questions.push(json!({"question": words, "options": options, "multiSelect": several}));
    }
    let from = From::OpenCode { session: session.into(), id: text(&form["id"]), keys };
    Some(Request::new(root, from, "question", "AskUserQuestion", json!({"questions": questions})))
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// For a part of an address.
pub fn encoded(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    text.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `None` for a session that never got a message.
fn agent(session: &Value, at_work: bool) -> Option<Agent> {
    let time = &session["time"];
    if !at_work && time["busy"].is_null() {
        return None;
    }
    let state = match session["outcome"].as_str() {
        _ if at_work => "working",
        Some("failed") => "failed",
        Some("interrupted") => "stopped",
        _ => "done",
    };
    let id = text(&session["id"]);
    Some(Agent {
        tool: Tool::OpenCode,
        session_id: Some(id.clone()),
        id: Some(id),
        name: session["title"].as_str().map(one_line).filter(|t| !t.is_empty()),
        cwd: text(&session["location"]["directory"]),
        kind: Tool::OpenCode.name().into(),
        state: Some(state.into()),
        started_at: time["created"].as_i64().unwrap_or(0),
        ..Default::default()
    })
}

impl OpenCode {
    pub fn is_on(&self) -> bool {
        self.service.is_some()
    }

    /// The server, if it runs. Its file can be older than that.
    pub fn running(&self) -> Result<Option<Server>> {
        self.service.as_ref().map_or(Ok(None), |file| Server::open(file))
    }

    /// The server, which starts if it has to.
    fn server(&self) -> Result<Server> {
        if let Some(server) = self.running()?
            && server.get("/api/session/active").is_ok()
        {
            return Ok(server);
        }
        let out = agents::run(Command::new(&self.program).args(["service", "start"]), START_PATIENCE)
            .with_context(|| format!("could not run {}", self.program.display()))?;
        if !out.status.success() {
            bail!("dogwatch needs OpenCode 2. Its background service did not start.");
        }
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(server) = self.running()?
                && server.get("/api/session/active").is_ok()
            {
                return Ok(server);
            }
            if Instant::now() > deadline {
                bail!("the background service of OpenCode did not start");
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn list(&self) -> Result<Vec<Agent>> {
        let Some(server) = self.running()? else { return Ok(Vec::new()) };
        match self.list_on(&server) {
            Err(e) if e.is::<Gone>() => Ok(Vec::new()),
            listed => listed,
        }
    }

    fn list_on(&self, server: &Server) -> Result<Vec<Agent>> {
        let active = server.get("/api/session/active")?;
        let active: Vec<String> =
            active["data"].as_object().into_iter().flatten().map(|(id, _)| id.clone()).collect();
        let sessions = server.get("/api/session?parentID=null&archived=false&limit=100")?;
        let mut sessions: Vec<Value> =
            sessions["data"].as_array().cloned().context("it gave an unexpected answer")?;

        // What subagents ask for is asked by the session that they work for.
        let mut at_work: HashMap<String, Vec<&String>> = HashMap::new();
        for id in &active {
            let known = sessions.iter().any(|s| s["id"] == **id);
            let root = if known { id.clone() } else { server.root(id)? };
            if sessions.iter().all(|s| s["id"] != *root) {
                sessions.push(server.session(&root)?);
            }
            at_work.entry(root).or_default().push(id);
        }

        let now = chrono::Utc::now().timestamp_millis();
        let mut agents = Vec::new();
        for session in &sessions {
            let id = text(&session["id"]);
            let active = at_work.get(&id);
            let updated = session["time"]["updated"].as_i64().unwrap_or(0);
            if active.is_none() && now - updated > KEPT {
                continue;
            }
            let Some(mut agent) = agent(session, active.is_some()) else { continue };
            for session in active.into_iter().flatten() {
                match server.request(&id, session)? {
                    None => continue,
                    Some(asked) => wait_for(&mut agent, asked),
                }
                break;
            }
            if agent.state.as_deref() == Some("failed") {
                agent.problem = server.why_it_failed(&id);
            }
            agents.push(agent);
        }
        Ok(agents)
    }

    pub fn start(&self, folder: &str, prompt: &str) -> Result<String> {
        let server = self.server()?;
        let session = server.post("/api/session", json!({"location": {"directory": folder}}))?;
        let id = session["data"]["id"].as_str().context("it did not say which session it started")?;
        self.send_on(&server, id, folder, prompt)?;
        Ok(id.into())
    }

    pub fn send(&self, id: &str, prompt: &str) -> Result<()> {
        let server = self.server()?;
        let folder = text(&server.session(id)?["location"]["directory"]);
        self.send_on(&server, id, &folder, prompt)
    }

    fn send_on(&self, server: &Server, id: &str, folder: &str, prompt: &str) -> Result<()> {
        let path = format!("/api/session/{}", encoded(id));
        if let Some(line) = prompt.strip_prefix('/') {
            let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            let place = encoded(folder);
            let has = |kind: &str, key: &str| -> Result<Option<String>> {
                let all = server.get(&format!("/api/{kind}?location%5Bdirectory%5D={place}"))?;
                let mut all = all["data"].as_array().into_iter().flatten();
                Ok(all.find(|c| c[key] == name).map(|c| text(&c[key])))
            };
            if has("command", "name")?.is_some() {
                return server
                    .post(&format!("{path}/command"), json!({"name": name, "text": rest.trim()}))
                    .map(drop);
            }
            if let Some(skill) = has("skill", "id")? {
                let body = json!({"text": prompt, "skills": [{"id": skill}]});
                return server.post(&format!("{path}/prompt"), body).map(drop);
            }
        }
        server.post(&format!("{path}/prompt"), json!({"text": prompt})).map(drop)
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        let server = self.running()?.ok_or(Gone)?;
        let done = server.post(&format!("/api/session/{}/interrupt", encoded(id)), json!({}))?;
        if done["interrupted"] == false {
            bail!("it was not working any more");
        }
        Ok(())
    }

    pub fn archive(&self, id: &str, archived: bool) -> Result<()> {
        let server = self.server()?;
        if server.session(id)?["time"]["archived"].is_null() != archived {
            return Ok(());
        }
        let path = format!("/api/session/{}", encoded(id));
        server.ask("PATCH", &path, Some(json!({"archived": archived})), PATIENCE).map(drop)
    }

    pub fn switch(&self, id: &str, to: Mode) -> Result<()> {
        let path = format!("/api/session/{}/agent", encoded(id));
        self.server()?.post(&path, json!({"agent": to.id()})).map(drop)
    }

    pub fn move_to(&self, id: &str, folder: &str) -> Result<()> {
        let server = self.server()?;
        server.post(&format!("/api/session/{}/move", encoded(id)), json!({"directory": folder}))?;
        let real = |path: &str| Path::new(path).canonicalize().unwrap_or_else(|_| path.into());
        let deadline = Instant::now() + PATIENCE;
        while real(&text(&server.session(id)?["location"]["directory"])) != real(folder) {
            if Instant::now() > deadline {
                bail!("OpenCode left it where it was. Press c to see why.");
            }
            thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }

    pub fn answer(&self, request: &Request, decision: &Decision) -> Result<()> {
        let From::OpenCode { session, id, keys } = &request.from else {
            bail!("this is not a request of OpenCode");
        };
        let server = self.running()?.ok_or(Gone)?;
        let (session, id) = (encoded(session), encoded(id));
        let (what, body) = match decision {
            Decision::Allow => ("permission", json!({"decision": "once"})),
            Decision::Deny(why) => ("permission", json!({"decision": "reject", "message": why})),
            Decision::Answers(answers) => {
                let of = |((key, several), given): (&(String, bool), &Vec<String>)| {
                    (key.clone(), if *several { json!(given) } else { json!(given.join(", ")) })
                };
                let answer: serde_json::Map<String, Value> = keys.iter().zip(answers).map(of).collect();
                ("form", json!({"answer": answer}))
            }
        };
        let path = format!("/api/session/{session}/{what}");
        // Somebody can have answered in OpenCode in the meantime.
        let open = server.get(&path)?;
        let mut open = open["data"].as_array().into_iter().flatten();
        if !open.any(|r| r["id"].as_str().map(encoded).as_ref() == Some(&id)) {
            bail!("it was already answered, or the agent moved on");
        }
        server.post(&format!("{path}/{id}/reply"), body).map(drop)
    }

    pub fn skills(&self, project: &Path) -> Result<Vec<Skill>> {
        let server = self.server()?;
        let place = encoded(&project.to_string_lossy());
        let mut skills = Vec::new();
        for (kind, name) in [("skill", "id"), ("command", "name")] {
            let all = server.ask(
                "GET",
                &format!("/api/{kind}?location%5Bdirectory%5D={place}"),
                None,
                START_PATIENCE,
            )?;
            for one in all["data"].as_array().ok_or_else(|| anyhow!("it gave an unexpected answer"))? {
                skills.push(Skill {
                    name: text(&one[name]),
                    description: one_line(one["description"].as_str().unwrap_or_default()),
                    // Those that come with OpenCode are in no folder.
                    builtin: !one["path"].as_str().is_some_and(|path| path.starts_with('/')),
                    ..Default::default()
                });
            }
        }
        skills.sort_by_key(|s| s.builtin);
        Ok(skills)
    }
}

/// Says in the list what an agent waits for.
pub fn wait_for(agent: &mut Agent, asked: Result<Request, &'static str>) {
    agent.state = Some("blocked".into());
    agent.waiting_for = Some(match &asked {
        Ok(request) if request.tool_name != "AskUserQuestion" => "permission prompt".into(),
        Ok(_) => "input needed".into(),
        Err(what) => (*what).into(),
    });
    agent.request = asked.ok();
}

#[cfg(all(test, unix))]
#[path = "opencode_tests.rs"]
mod tests;
