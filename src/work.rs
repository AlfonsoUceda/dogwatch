//! Follows what Claude is busy with, from the end of its transcript: the tool that runs, the
//! commands left in the background, and the subagents. Part of `transcript.rs`, because it goes
//! by the same internal format.

use super::{Role, Settings, clean, describe_tool, lines_after, parse, text_of};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The tools that start a subagent, by their name now and in older versions.
const DELEGATES: [&str; 2] = ["Agent", "Task"];

/// What an agent is busy with. Times are Unix milliseconds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Work {
    /// The tools that run now, and that Claude waits for.
    pub calls: Vec<Job>,
    /// The commands that run in the background.
    pub shells: Vec<Job>,
    /// The subagents started last, each followed by those that it started.
    pub subagents: Vec<Subagent>,
    /// Whether Claude came to the end of its turn.
    pub over: bool,
    /// When the last thing happened.
    pub last: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    id: String,
    /// The command, for a shell. Anything else starts with the name of its tool.
    pub what: String,
    pub is_command: bool,
    pub since: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Subagent {
    /// Its own transcript.
    pub path: PathBuf,
    pub task: String,
    /// Such as `Explore`.
    pub kind: String,
    /// How many subagents are between Claude and this one.
    pub depth: usize,
    pub since: i64,
    pub ended: Option<i64>,
    /// What it does now, unless it is thinking.
    pub step: Option<Job>,
}

impl Work {
    pub fn running(&self) -> usize {
        self.subagents.iter().filter(|s| s.ended.is_none()).count()
    }

    /// Whether Claude has finished, and only commands in the background go on.
    pub fn left_running(&self) -> bool {
        self.over && self.calls.is_empty() && self.running() == 0 && !self.shells.is_empty()
    }
}

/// The conversation of a subagent. It is not in the index.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Conversation {
    pub path: PathBuf,
    pub messages: Vec<(Role, String)>,
    pub settings: Settings,
}

/// What the screen needs to know.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wanted {
    /// The key and the transcript of each agent that is busy.
    pub agents: Vec<(String, PathBuf)>,
    /// The same for the selected one, which can have subagents to show after it has finished.
    pub selected: Option<(String, PathBuf)>,
    /// The subagent whose conversation is open.
    pub open: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seen {
    pub work: HashMap<String, Work>,
    pub open: Option<Conversation>,
}

/// Reads only what is new in the transcripts. The first look at one reads all of it.
#[derive(Default)]
pub struct Watcher {
    agents: HashMap<String, Follower>,
    open: Option<(u64, Conversation)>,
}

impl Watcher {
    pub fn look(&mut self, wanted: &Wanted) -> Seen {
        let selected = wanted.selected.as_ref().filter(|(_, path)| subagents_of(path).is_dir());
        let agents: Vec<_> = wanted.agents.iter().chain(selected).collect();
        self.agents.retain(|key, f| agents.iter().any(|(k, path)| k == key && *path == f.log.path));
        let mut work = HashMap::new();
        for (key, path) in agents {
            let follower = self.agents.entry(key.clone()).or_insert_with(|| Follower::new(path));
            work.insert(key.clone(), follower.look());
        }
        self.open.take_if(|(_, open)| wanted.open.as_ref() != Some(&open.path));
        if let Some(path) = &wanted.open {
            let new = || (0, Conversation { path: path.clone(), ..Default::default() });
            let (read, open) = self.open.get_or_insert_with(new);
            for line in lines_after(path, read).into_iter().flatten() {
                let Some(entry) = parse(&String::from_utf8_lossy(&line), true) else { continue };
                open.messages.extend(entry.messages);
                let Settings { model, effort, mode } = entry.settings;
                let now = &mut open.settings;
                now.model = model.or(now.model.take());
                now.effort = effort.or(now.effort.take());
                now.mode = mode.or(now.mode.take());
            }
        }
        Seen { work, open: self.open.as_ref().map(|(_, open)| open.clone()) }
    }
}

/// Where Claude Code keeps the transcripts of the subagents of a conversation.
fn subagents_of(transcript: &Path) -> PathBuf {
    transcript.with_extension("").join("subagents")
}

/// A subagent, as the one that started it knows it.
struct Launch {
    /// The call of the tool.
    call: String,
    /// Its id, once it is known. One that Claude waits for gets none here.
    agent: Option<String>,
    /// Goes away when the computer starts again, and the subagent with it.
    output: Option<PathBuf>,
    task: String,
    kind: String,
    since: i64,
    ended: Option<i64>,
}

/// One transcript, and what goes on at its end.
#[derive(Default)]
struct Log {
    path: PathBuf,
    read: u64,
    /// The id of Claude's last answer. All calls of an answer end before the next one.
    answer: String,
    calls: Vec<Job>,
    shells: Vec<(Job, Option<PathBuf>)>,
    launched: Vec<Launch>,
    over: bool,
    first: Option<i64>,
    last: Option<i64>,
}

impl Log {
    fn new(path: &Path) -> Log {
        Log { path: path.into(), ..Default::default() }
    }

    fn update(&mut self) {
        let size = self.path.metadata().map_or(0, |m| m.len());
        if size < self.read {
            *self = Log::new(&self.path);
        }
        if size == self.read {
            return;
        }
        let (path, mut read) = (self.path.clone(), self.read);
        for line in lines_after(&path, &mut read).into_iter().flatten() {
            if let Ok(v) = serde_json::from_slice::<Value>(&line) {
                self.take(&v);
            }
        }
        self.read = read;
    }

    fn take(&mut self, v: &Value) {
        let at = v["timestamp"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
        let Some(at) = at.map(|t| t.timestamp_millis()) else { return };
        match v["type"].as_str() {
            Some("assistant") => self.answer(&v["message"], at),
            Some("user") => self.result(v, at),
            // Comes here first when Claude is busy with something else.
            Some("queue-operation") => {
                self.notice(v["content"].as_str().unwrap_or_default(), at);
                return;
            }
            _ => return,
        }
        self.first.get_or_insert(at);
        self.last = self.last.max(Some(at));
    }

    fn answer(&mut self, message: &Value, at: i64) {
        let id = message["id"].as_str().unwrap_or_default();
        if id.is_empty() || id != self.answer {
            self.nothing_runs(at);
            self.answer = id.into();
        }
        // Without a reason, the answer goes on in the next line.
        self.over = message["stop_reason"].as_str().is_some_and(|why| why != "tool_use");
        for block in message["content"].as_array().into_iter().flatten() {
            if block["type"] != "tool_use" {
                continue;
            }
            self.over = false;
            let (name, input) = (block["name"].as_str().unwrap_or_default(), &block["input"]);
            let call = block["id"].as_str().unwrap_or_default().to_string();
            if DELEGATES.contains(&name) {
                // A new round. Those of the last one were all read by Claude.
                if self.launched.iter().all(|l| l.ended.is_some()) {
                    self.launched.clear();
                }
                let task = text_of(&input["description"]).unwrap_or_else(|| "Subagent".into());
                let kind = text_of(&input["subagent_type"]).unwrap_or_default();
                let (agent, output, ended) = (None, None, None);
                self.launched.push(Launch { call, agent, output, task, kind, since: at, ended });
                continue;
            }
            if let Some(task) = input["task_id"].as_str().or(input["shell_id"].as_str())
                && ["TaskStop", "KillShell"].contains(&name)
            {
                self.end(task, at);
            }
            let command = input["command"].as_str().map(clean).filter(|c| !c.is_empty());
            let is_command = command.is_some();
            let what = command.unwrap_or_else(|| clean(&describe_tool(block)));
            self.calls.push(Job { id: call, what, is_command, since: at });
        }
    }

    fn result(&mut self, v: &Value, at: i64) {
        let content = &v["message"]["content"];
        self.over = false;
        let mut is_result = false;
        for block in content.as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
            is_result = true;
            let call = block["tool_use_id"].as_str().unwrap_or_default();
            let about = &v["toolUseResult"];
            if let Some(i) = self.calls.iter().position(|c| c.id == call) {
                let job = self.calls.remove(i);
                if let Some(id) = about["backgroundTaskId"].as_str() {
                    let output = about["backgroundOutputPath"].as_str().map(PathBuf::from);
                    self.shells.push((Job { id: id.into(), ..job }, output));
                }
            }
            if let Some(launch) = self.launched.iter_mut().find(|l| l.call == call) {
                if about["isAsync"] == true {
                    launch.agent = about["agentId"].as_str().map(Into::into);
                    launch.output = about["outputFile"].as_str().map(PathBuf::from);
                } else {
                    launch.ended = Some(at);
                }
            }
        }
        if is_result {
            return;
        }
        let blocks = content.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str());
        for text in content.as_str().into_iter().chain(blocks) {
            self.notice(text, at);
            if text.starts_with("[Request interrupted by user") {
                self.nothing_runs(at);
                self.over = true;
            }
        }
    }

    /// Takes in that something in the background has ended.
    fn notice(&mut self, text: &str, at: i64) {
        if !text.starts_with("<task-notification>") {
            return;
        }
        let part = |name: &str| text.split_once(&format!("<{name}>"))?.1.split('<').next();
        if let Some(task) = part("task-id").filter(|_| part("status").is_some_and(|s| s != "running")) {
            self.end(task, at);
        }
    }

    fn end(&mut self, task: &str, at: i64) {
        self.shells.retain(|(job, _)| job.id != task);
        let is_it = |l: &&mut Launch| l.agent.as_deref() == Some(task);
        if let Some(launch) = self.launched.iter_mut().find(is_it) {
            launch.ended.get_or_insert(at);
        }
    }

    /// Claude goes on, so nothing that it waited for can still run.
    fn nothing_runs(&mut self, at: i64) {
        self.calls.clear();
        for launch in self.launched.iter_mut().filter(|l| l.agent.is_none()) {
            launch.ended.get_or_insert(at);
        }
    }
}

/// What Claude Code notes down about a subagent, next to its transcript.
#[derive(Clone)]
struct About {
    id: String,
    call: Option<String>,
    parent: Option<String>,
    task: Option<String>,
    kind: Option<String>,
    finished: bool,
}

struct Follower {
    log: Log,
    about: HashMap<PathBuf, About>,
    /// The transcripts of the subagents on screen.
    logs: HashMap<PathBuf, Log>,
}

impl Follower {
    fn new(path: &Path) -> Follower {
        Follower { log: Log::new(path), about: HashMap::new(), logs: HashMap::new() }
    }

    fn look(&mut self) -> Work {
        self.log.update();
        let is_there = |output: &Option<PathBuf>| output.as_ref().is_none_or(|path| path.exists());
        self.log.shells.retain(|(_, output)| is_there(output));
        for launch in self.log.launched.iter_mut().filter(|l| l.ended.is_none() && !is_there(&l.output)) {
            launch.ended = Some(launch.since);
        }
        let mut subagents = Vec::new();
        if !self.log.launched.is_empty() {
            let folder = subagents_of(&self.log.path);
            self.read_about(&folder);
            let mut logs = std::mem::take(&mut self.logs);
            for launch in &self.log.launched {
                let about = self
                    .about
                    .values()
                    .find(|a| a.call.as_ref() == Some(&launch.call) || launch.agent.as_ref() == Some(&a.id));
                let Some(id) = about.map(|a| &a.id).or(launch.agent.as_ref()) else { continue };
                let first = subagents.len();
                self.add(&folder, id, 0, launch.ended, &mut logs, &mut subagents);
                if let Some(added) = subagents.get_mut(first) {
                    added.task = launch.task.clone();
                    added.since = launch.since;
                    if !launch.kind.is_empty() {
                        added.kind = launch.kind.clone();
                    }
                }
            }
            logs.retain(|path, _| subagents.iter().any(|s| s.path == *path));
            self.logs = logs;
        }
        Work {
            calls: self.log.calls.clone(),
            shells: self.log.shells.iter().map(|(job, _)| job.clone()).collect(),
            subagents,
            over: self.log.over,
            last: self.log.last,
        }
    }

    /// Adds a subagent and those that it started.
    fn add(
        &self,
        folder: &Path,
        id: &str,
        depth: usize,
        ended: Option<i64>,
        logs: &mut HashMap<PathBuf, Log>,
        out: &mut Vec<Subagent>,
    ) {
        let path = folder.join(format!("agent-{id}.jsonl"));
        // A subagent cannot be below itself, whatever the files say.
        if out.iter().any(|s| s.path == path) {
            return;
        }
        let log = logs.entry(path.clone()).or_insert_with(|| Log::new(&path));
        log.update();
        let about = self.about.values().find(|a| a.id == id);
        out.push(Subagent {
            path,
            task: about.and_then(|a| a.task.clone()).unwrap_or_else(|| "Subagent".into()),
            kind: about.and_then(|a| a.kind.clone()).unwrap_or_default(),
            depth,
            since: log.first.unwrap_or_default(),
            ended,
            step: log.calls.first().filter(|_| ended.is_none()).cloned(),
        });
        let mut below: Vec<&About> =
            self.about.values().filter(|a| a.parent.as_deref() == Some(id)).collect();
        below.sort_by(|a, b| a.id.cmp(&b.id));
        for about in below {
            let path = folder.join(format!("agent-{}.jsonl", about.id));
            let log = logs.entry(path.clone()).or_insert_with(|| Log::new(&path));
            log.update();
            let over = ended.or(log.last.filter(|_| about.finished));
            self.add(folder, &about.id, depth + 1, over, logs, out);
        }
    }

    fn read_about(&mut self, folder: &Path) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let Some(id) = name.strip_prefix("agent-").and_then(|n| n.strip_suffix(".meta.json")) else {
                continue;
            };
            if self.about.get(&path).is_some_and(|a| a.finished) {
                continue;
            }
            let Some(v) = fs::read(&path).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok())
            else {
                continue;
            };
            let text = |key: &str| text_of(&v[key]);
            let about = About {
                id: id.into(),
                call: text("toolUseId"),
                parent: text("parentAgentId"),
                task: text("description"),
                kind: text("agentType"),
                finished: v["finished"] == true,
            };
            self.about.insert(path, about);
        }
    }
}

#[cfg(test)]
#[path = "work_tests.rs"]
mod tests;
