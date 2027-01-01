//! Answers an agent without opening it. For Claude Code, this is in the two ways that it documents.
//! For OpenCode and Codex, `tool.rs` passes the same answers on to their background programs.
//!
//! Permission prompts and questions with choices are answered by a `PermissionRequest` hook,
//! which dogwatch gives to the agents it starts, and with `everywhere.rs` to all others too.
//! Claude Code runs it next to its own prompt, and the first answer counts. The hook leaves the request in a file, holds a lock on it
//! while it waits, and passes on the answer that appears beside it.
//!
//! Any other question ended the agent's turn, so the answer is its next prompt: the agent
//! is stopped and resumed with it. Agents that are done and past sessions are continued in
//! the same way.

use crate::agents::{self, Agent, Phase};
use crate::app::edit;
use crate::archive::{create_private, create_private_dir};
use crate::index::{Message, Session};
use crate::tool::{Tool, is_ready};
use crate::transcript::Call;
use anyhow::{Context, Result, bail};
use ratatui::crossterm::event::KeyCode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime};

const POLL: Duration = Duration::from_millis(200);
/// How long the hook waits for you, in seconds. Claude Code's own prompt stays after that.
const PATIENCE: u32 = 7 * 86400;

/// Who asks, and how the answer gets there.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum From {
    /// The hook of Claude Code, through the file of the request.
    #[default]
    Hook,
    OpenCode {
        /// The session that asks, which can be a subagent.
        session: String,
        id: String,
        /// The name of each question, and whether it takes several answers.
        keys: Vec<(String, bool)>,
    },
    Codex {
        /// The thread that asks, which can be a subagent.
        thread: String,
        turn: String,
        /// The call that it is about.
        item: String,
        /// The number that the daemon waits for. It is another one for each connection.
        number: Value,
        /// The name of each question.
        keys: Vec<String>,
    },
}

/// What you decided about a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow,
    /// With what you said about it.
    Deny(Option<String>),
    /// For each question, what you picked and typed.
    Answers(Vec<Vec<String>>),
}

/// What an agent asks.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Request {
    pub session_id: String,
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: Value,
    /// The conversation that it is from, and the subagent in it, if it is from one.
    #[serde(default)]
    transcript_path: PathBuf,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(skip)]
    file: PathBuf,
    #[serde(skip, default = "SystemTime::now")]
    asked: SystemTime,
    #[serde(skip)]
    pub from: From,
    /// What its tool calls it, if that is another name than `tool_name`.
    #[serde(skip)]
    call: Option<String>,
}

impl Request {
    /// What an agent of another tool asks, in the words of Claude Code.
    pub fn new(session: &str, from: From, call: &str, name: &str, input: Value) -> Request {
        Request {
            session_id: session.into(),
            tool_name: name.into(),
            tool_input: input,
            transcript_path: PathBuf::new(),
            agent_id: None,
            file: PathBuf::new(),
            asked: SystemTime::UNIX_EPOCH,
            from,
            call: Some(call.into()),
        }
    }

    /// Whether it is what the same agent asked before. Looking again can give it another number.
    pub fn is_same(&self, other: &Request) -> bool {
        let without_number = |r: &Request| {
            let mut r = r.clone();
            if let From::Codex { number, .. } = &mut r.from {
                *number = Value::Null;
            }
            r
        };
        without_number(self) == without_number(other)
    }
}

fn folder() -> Option<PathBuf> {
    Some(crate::index::default_folder()?.join("requests"))
}

/// The hook as Claude Code starts it. When two settings have the same one, it runs once.
pub fn handler() -> Option<Value> {
    let program = agents::program()?;
    Some(json!({"type": "command", "command": program, "args": ["hook", folder()?], "timeout": PATIENCE}))
}

/// Whether the session that started the hook shows its prompts to somebody. `claude -p`, and programs
/// that use Claude Code, would wait for the hook and not go on.
pub fn is_watched(entrypoint: Option<&str>) -> bool {
    entrypoint == Some("cli")
}

/// Settings for a new agent that make it send its requests here.
pub fn settings() -> Option<String> {
    let hook = handler()?;
    Some(json!({"hooks": {"PermissionRequest": [{"hooks": [hook]}]}}).to_string())
}

/// The hook: waits for an answer to the request in `input`, and writes it to `out`.
/// Stops when `wanted` says that nobody waits for it any more, its file is removed, or the
/// transcript has a result. Claude Code does not tell it that you answered in its own prompt.
pub fn hook(
    folder: &Path,
    mut input: impl Read,
    mut out: impl Write,
    wanted: impl Fn() -> bool,
) -> Result<()> {
    let mut text = String::new();
    input.read_to_string(&mut text)?;
    let request: Request = serde_json::from_str(&text)?;
    // Claude Code shows the prompt of a subagent only after its hooks, so waiting here would hide it.
    if request.agent_id.is_some() {
        return Ok(());
    }
    // A plan needs reading in full, which is what opening the agent is for.
    if request.tool_name == "ExitPlanMode" {
        return Ok(());
    }
    let mut call = Call::new(request.transcript_path, request.tool_name, request.tool_input);
    create_private_dir(folder)?;
    let file = folder.join(format!("{}.json", std::process::id()));
    let new = file.with_extension("new");
    let mut held = create_private(&new)?;
    held.set_len(0)?;
    held.lock()?;
    held.write_all(text.as_bytes())?;
    let _ = fs::remove_file(answer_to(&file));
    fs::rename(&new, &file)?;

    while wanted() && file.exists() && !call.is_over() {
        if let Ok(answer) = fs::read(answer_to(&file)) {
            out.write_all(&answer)?;
            out.flush()?;
            break;
        }
        thread::sleep(POLL);
    }
    // The request goes last: that tells dogwatch that the answer was passed on.
    let _ = fs::remove_file(answer_to(&file));
    let _ = fs::remove_file(&file);
    Ok(())
}

fn answer_to(request: &Path) -> PathBuf {
    request.with_extension("answer")
}

/// Gives each waiting agent its latest request, and drops requests that are over.
/// `listed` is when Claude Code began to list the agents.
pub fn attach_requests(agents: &mut [Agent], listed: SystemTime) {
    if let Some(folder) = folder() {
        attach_requests_in(&folder, agents, listed);
    }
}

fn attach_requests_in(folder: &Path, agents: &mut [Agent], listed: SystemTime) {
    let mut requests: Vec<Request> =
        fs::read_dir(folder).into_iter().flatten().filter_map(|entry| read(&entry.ok()?.path())).collect();
    requests.sort_by_key(|r| r.asked);
    for request in requests {
        let same = |a: &&mut Agent| a.session_id.as_ref() == Some(&request.session_id);
        let Some(agent) = agents.iter_mut().find(same) else { continue };
        if agent.phase() == Phase::NeedsInput {
            agent.request = Some(request);
        } else if listed.duration_since(request.asked).is_ok_and(|age| age > Duration::from_secs(5)) {
            // Answered inside the agent. Claude Code does not tell the hook, which ends without its file.
            let _ = fs::remove_file(&request.file);
        }
    }
}

fn read(path: &Path) -> Option<Request> {
    if path.extension()? != "json" {
        return None;
    }
    let mut file = File::open(path).ok()?;
    if !matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)) {
        // The hook that held the lock is gone, and its agent with it.
        let _ = fs::remove_file(path);
        return None;
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    let asked = file.metadata().and_then(|m| m.modified()).ok()?;
    Some(Request { file: path.into(), asked, ..serde_json::from_str(&text).ok()? })
}

/// One question of Claude Code's `AskUserQuestion` tool.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
pub struct Question {
    pub question: String,
    pub options: Vec<Choice>,
    pub multi_select: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub label: String,
    pub description: String,
}

pub enum Kind {
    /// `refusing` once you said no, and can say why.
    Permission {
        refusing: bool,
    },
    Choices {
        questions: Vec<Question>,
        answers: Vec<Vec<String>>,
        picked: BTreeSet<usize>,
    },
    /// A message to an agent that ended its turn.
    Open,
}

/// The dialog. It keeps what it is about, because the list can move while it is open.
pub struct Reply {
    pub title: String,
    pub kind: Kind,
    pub request: Option<Request>,
    pub text: String,
    /// Whether the text waited in line before this opened.
    pub waited: bool,
    /// Why it would wait in line now, if it would.
    pub waits: Option<&'static str>,
    tool: Tool,
    /// Whether it answers what the agent asked.
    asked: bool,
    /// The agent, or `None` for a past session and for an agent in another terminal.
    id: Option<String>,
    session: String,
    /// The end of the conversation, which shows above the request.
    pub earlier: Vec<Message>,
    /// First visible line. `None` shows the request from its start, with what fits above it.
    pub top: Option<usize>,
    /// How many lines are above and below the visible ones.
    pub above: usize,
    pub below: usize,
    /// How far a permission request was on screen, and the width it had there.
    pub seen: usize,
    pub width: u16,
}

/// What a key did to the dialog.
pub enum Next {
    Stay,
    Close,
    Send(Box<Answer>),
}

/// An answer on its way to an agent.
pub struct Answer {
    pub tool: Tool,
    pub session: String,
    /// What you typed, to give it back if it cannot be delivered.
    pub typed: String,
    to: To,
    when: When,
}

/// What an agent has to be doing for a message to go to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// Anything but working: it asked for this.
    Asked,
    /// Nothing, and waiting for nothing.
    Free,
    /// It came to the end of its work by itself.
    Done,
}

/// The agent cannot take a message at this moment.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the agent is no longer waiting for it")
    }
}

impl std::error::Error for Busy {}

enum To {
    Request { request: Box<Request>, decision: Decision },
    Agent { id: String },
    Past,
}

/// Whether `Reply::new` can answer this agent.
pub fn can_answer(agent: &Agent) -> bool {
    agent.session_id.is_some()
        && agent.phase() == Phase::NeedsInput
        && (agent.request.is_some() || agent.id.is_some() && !is_prompt(agent))
}

/// Whether Claude Code shows a prompt that a new message would not answer.
pub fn is_prompt(agent: &Agent) -> bool {
    agent.status.as_deref() == Some("waiting") || agent.waiting_for.is_some()
}

/// Whether an agent can get messages from here, now or when it has finished.
pub fn can_take(agent: &Agent) -> bool {
    agent.id.is_some() && agent.session_id.is_some()
}

/// Whether `r` writes to the agent, instead of answering it.
pub fn can_write(agent: &Agent) -> bool {
    can_take(agent) && agent.phase() != Phase::NeedsInput
}

impl Reply {
    pub fn new(name: &str, agent: &Agent, mut earlier: Vec<Message>) -> Result<Reply> {
        let asked = agent.phase() == Phase::NeedsInput;
        // The hook takes an answer there too. A message would need a way to attach to it.
        if agent.id.is_none() && !can_answer(agent) {
            let what = if asked { "Answer" } else { "Write to" };
            bail!("It is open in another terminal. {what} it there.");
        }
        let Some(session) = &agent.session_id else {
            bail!("It has no conversation to continue.");
        };
        if asked && !can_answer(agent) {
            bail!("Only {} can show what it asks. Press c to open it.", agent.tool.name());
        }
        let request = agent.request.clone().filter(|_| is_prompt(agent));
        let kind = match &request {
            None => Kind::Open,
            Some(r) if r.tool_name == "AskUserQuestion" => {
                let questions: Vec<Question> =
                    serde_json::from_value(r.tool_input["questions"].clone()).unwrap_or_default();
                if questions.is_empty() {
                    bail!("dogwatch can't read this question. Press c to open {}.", agent.tool.name());
                }
                Kind::Choices { questions, answers: Vec::new(), picked: BTreeSet::new() }
            }
            Some(_) => Kind::Permission { refusing: false },
        };
        // The request shows what the last tool is about to do, and in full.
        let pending = |r: &Request| {
            earlier.last().is_some_and(|m| m.is_call_of(r.call.as_ref().unwrap_or(&r.tool_name)))
        };
        if request.as_ref().is_some_and(pending) {
            earlier.pop();
        }
        Ok(Reply {
            title: format!("{} {name}", if asked { "Answer" } else { "Write to" }),
            kind,
            request,
            text: String::new(),
            waited: false,
            waits: None,
            tool: agent.tool,
            asked,
            id: agent.id.clone(),
            session: session.clone(),
            earlier,
            top: None,
            above: 0,
            // Not on screen yet, so none of it was seen.
            below: usize::MAX,
            seen: 0,
            width: 0,
        })
    }

    /// A message that continues a past session in the background.
    pub fn past(name: &str, session: &Session, earlier: Vec<Message>) -> Reply {
        Reply {
            title: format!("Continue {name}"),
            kind: Kind::Open,
            request: None,
            text: String::new(),
            waited: false,
            waits: None,
            tool: session.tool,
            asked: false,
            id: None,
            session: session.id.clone(),
            earlier,
            top: None,
            above: 0,
            below: usize::MAX,
            seen: 0,
            width: 0,
        }
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// Whether it continues a session that is no agent.
    pub fn is_past(&self) -> bool {
        // An agent in another terminal has no id either, but asks for something.
        self.id.is_none() && !self.asked
    }

    /// Whether what you type is a message of its own, and not an answer.
    pub fn is_message(&self) -> bool {
        matches!(self.kind, Kind::Open) && !self.asked
    }

    /// Whether letters go into the text field.
    pub fn typing(&self) -> bool {
        !matches!(self.kind, Kind::Permission { refusing: false })
    }

    pub fn key(&mut self, code: KeyCode, ctrl: bool) -> Next {
        match code {
            KeyCode::Up => self.top = Some(self.above.saturating_sub(1)),
            KeyCode::Down => self.top = Some(self.above + self.below.min(1)),
            KeyCode::PageUp => self.top = Some(self.above.saturating_sub(10)),
            KeyCode::PageDown => self.top = Some(self.above + self.below.min(10)),
            KeyCode::Esc => match &mut self.kind {
                Kind::Permission { refusing } if *refusing => *refusing = false,
                _ => return Next::Close,
            },
            _ => return self.answer_key(code, ctrl),
        }
        Next::Stay
    }

    fn answer_key(&mut self, code: KeyCode, ctrl: bool) -> Next {
        let typed = self.text.trim().to_string();
        match &mut self.kind {
            Kind::Permission { refusing: refusing @ false } => match code {
                // Nothing is allowed before all of it was on screen.
                KeyCode::Char('y') if !ctrl && self.below == 0 => {
                    return self.decide(Decision::Allow);
                }
                KeyCode::Char('n') if !ctrl => *refusing = true,
                _ => {}
            },
            Kind::Permission { .. } if code == KeyCode::Enter => {
                return self.decide(Decision::Deny((!typed.is_empty()).then_some(typed)));
            }
            Kind::Choices { questions, answers, picked } => {
                let question = &questions[answers.len()];
                match code {
                    KeyCode::Enter => {
                        let labels = picked.iter().map(|&i| question.options[i].label.clone());
                        let own = (!typed.is_empty()).then_some(typed);
                        let answer: Vec<String> = labels.chain(own).collect();
                        if answer.is_empty() {
                            return Next::Stay;
                        }
                        answers.push(answer);
                        picked.clear();
                        (self.top, self.below) = (None, 0);
                        if answers.len() < questions.len() {
                            self.text.clear();
                            return Next::Stay;
                        }
                        let answers = std::mem::take(answers);
                        return self.decide(Decision::Answers(answers));
                    }
                    KeyCode::Char(c) if !ctrl && self.text.is_empty() => {
                        let number = c.to_digit(10).map_or(0, |n| n as usize);
                        if !(1..=question.options.len()).contains(&number) {
                            edit(&mut self.text, code, ctrl);
                            // One answer: your own words replace a choice.
                            if !question.multi_select {
                                picked.clear();
                            }
                        } else if !picked.remove(&(number - 1)) {
                            if !question.multi_select {
                                picked.clear();
                            }
                            picked.insert(number - 1);
                        }
                    }
                    _ => {
                        edit(&mut self.text, code, ctrl);
                    }
                }
            }
            Kind::Open if code == KeyCode::Enter => {
                if !typed.is_empty() {
                    let to = self.id.clone().map_or(To::Past, |id| To::Agent { id });
                    let when = if self.asked { When::Asked } else { When::Free };
                    let session = self.session.clone();
                    return Next::Send(Box::new(Answer { tool: self.tool, session, typed, to, when }));
                }
            }
            _ => {
                edit(&mut self.text, code, ctrl);
            }
        }
        Next::Stay
    }

    fn decide(&self, decision: Decision) -> Next {
        let Some(request) = self.request.clone() else { return Next::Close };
        let to = To::Request { request: Box::new(request), decision };
        let (session, typed) = (self.session.clone(), self.text.clone());
        Next::Send(Box::new(Answer { tool: self.tool, session, typed, to, when: When::Asked }))
    }
}

impl Answer {
    /// A message of its own, or `None` if the agent cannot get one from here.
    pub fn message(agent: &Agent, typed: String) -> Option<Answer> {
        let (id, session) = (agent.id.clone()?, agent.session_id.clone()?);
        Some(Answer { tool: agent.tool, session, typed, to: To::Agent { id }, when: When::Free })
    }

    /// A message that continues a past session.
    pub fn past(tool: Tool, session: String, typed: String) -> Answer {
        Answer { tool, session, typed, to: To::Past, when: When::Free }
    }

    /// The same message, to be sent only if the agent has finished.
    pub fn once_done(self) -> Answer {
        Answer { when: When::Done, ..self }
    }

    /// Whether it goes out because its agent has finished, and not because of a key.
    pub fn is_by_itself(&self) -> bool {
        self.when == When::Done
    }

    /// Whether it answers what the agent asked. Later it would mean something else.
    pub fn is_reply(&self) -> bool {
        self.when == When::Asked
    }

    /// Delivers the answer to Claude Code. Takes up to a few seconds.
    pub fn send(&self, claude: &Path, past: Option<&Session>) -> Result<()> {
        match &self.to {
            To::Request { request, decision } => pass_on(request, &decision.for_hook(request)),
            To::Agent { id } => self.prompt(claude, id),
            To::Past => self.revive(claude, past.context("the session is gone")?),
        }
    }

    /// The request that it answers, if it is not a message of its own.
    pub fn request(&self) -> Option<&Request> {
        match &self.to {
            To::Request { request, .. } => Some(request),
            _ => None,
        }
    }

    /// The request that it answers, with the answer.
    pub fn decision(&self) -> Option<(&Request, &Decision)> {
        match &self.to {
            To::Request { request, decision } => Some((request, decision)),
            _ => None,
        }
    }

    /// Whether the agent can take the message at this moment.
    pub fn check(&self, agent: &Agent) -> Result<()> {
        if !is_ready(self.when, agent) || is_prompt(agent) {
            bail!(Busy);
        }
        check_folder(&agent.cwd)
    }

    /// Whether it continues a session that is no agent yet.
    pub fn is_past(&self) -> bool {
        matches!(self.to, To::Past)
    }

    fn revive(&self, claude: &Path, session: &Session) -> Result<()> {
        // It can have been opened since, and two processes must not write to one conversation.
        let agents = agents::list(claude)?;
        if agents.iter().any(|a| a.session_id.as_ref() == Some(&session.id)) {
            bail!("it is an agent again, so write to it in the list of agents");
        }
        self.resume(claude, session.folder()).map(|_| ())
    }

    fn prompt(&self, claude: &Path, id: &str) -> Result<()> {
        // The list on screen can be seconds old, and stopping must not interrupt any work.
        let agents = agents::list(claude)?;
        let agent = agents.iter().find(|a| a.id.as_deref() == Some(id)).context("the agent is gone")?;
        self.check(agent)?;
        // Claude Code continues a running session in a copy, and a stopped one in place.
        if agent.is_running() {
            agents::stop_to_resume(claude, id)?;
        }
        if let Some(other) = self.resume(claude, &agent.cwd)?.filter(|other| other != id) {
            bail!("Claude Code continued in a copy of the agent, {other}");
        }
        Ok(())
    }

    /// Any option here would start a copy. The session keeps those it was started with.
    fn resume(&self, claude: &Path, cwd: &str) -> Result<Option<String>> {
        check_folder(cwd)?;
        let mut resume = Command::new(claude);
        resume.args(["--resume", &self.session, "--bg", "--", &self.typed]).current_dir(cwd);
        agents::start(&mut resume)
    }
}

impl Decision {
    /// What the hook passes on to Claude Code.
    fn for_hook(&self, request: &Request) -> Value {
        let decision = match self {
            Decision::Allow => json!({"behavior": "allow"}),
            Decision::Deny(why) => {
                let why = why.as_deref().unwrap_or("The user said no to this.");
                json!({"behavior": "deny", "message": why})
            }
            Decision::Answers(answers) => {
                let mut input = request.tool_input.clone();
                let questions = input["questions"].as_array().into_iter().flatten();
                let words = questions.map(|q| q["question"].as_str().unwrap_or_default().to_string());
                let answers: serde_json::Map<String, Value> =
                    words.zip(answers.iter().map(|a| a.join(", ").into())).collect();
                input["answers"] = answers.into();
                json!({"behavior": "allow", "updatedInput": input})
            }
        };
        json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
    }
}

pub fn check_folder(cwd: &str) -> Result<()> {
    if !Path::new(cwd).is_dir() {
        bail!("its directory no longer exists: {cwd}");
    }
    Ok(())
}

fn pass_on(request: &Request, output: &Value) -> Result<()> {
    let over = "it was already answered, or the agent moved on";
    // The number of a hook can be used again, so check that this is still the same request.
    if read(&request.file).as_ref() != Some(request) {
        bail!(over);
    }
    let answer = answer_to(&request.file);
    let new = answer.with_extension("answer-new");
    let mut file = create_private(&new)?;
    file.set_len(0)?;
    file.write_all(output.to_string().as_bytes())?;
    fs::rename(&new, &answer)?;
    for _ in 0..25 {
        if !request.file.exists() {
            return Ok(());
        }
        thread::sleep(POLL);
    }
    let _ = fs::remove_file(&answer);
    bail!("the agent did not take it");
}

/// The settings of a tool that its description leaves out, one on each line.
fn others(input: &Value, shown: &[&str]) -> String {
    let fields = input.as_object().into_iter().flatten();
    let set = fields.filter(|(name, value)| {
        !shown.contains(&name.as_str()) && !value.is_null() && **value != Value::Bool(false)
    });
    set.map(|(name, value)| format!("\n{name}: {value}")).collect()
}

/// What a tool would do, in words and in full.
pub fn describe(request: &Request) -> (String, String) {
    let input = &request.tool_input;
    let field = |name: &str| input[name].as_str().unwrap_or_default();
    let marked = |sign: &str, text: &str| text.lines().map(|l| format!("{sign} {l}\n")).collect::<String>();
    let (title, body) = match request.tool_name.as_str() {
        "Bash" | "PowerShell" if input["command"].is_string() => {
            let outside = "dangerouslyDisableSandbox";
            let free = !matches!(input[outside], Value::Null | Value::Bool(false));
            let title =
                if free { "Wants to run a command outside the sandbox" } else { "Wants to run a command" };
            // The dialog shows the description apart.
            let rest = others(input, &["command", "description", outside]);
            let gap = if rest.is_empty() { "" } else { "\n" };
            (title.into(), field("command").to_string() + gap + &rest)
        }
        "Write" if input["content"].is_string() => {
            let rest = others(input, &["file_path", "content"]);
            (format!("Wants to write {}", field("file_path")), marked("+", field("content")) + &rest)
        }
        "Edit" if input["new_string"].is_string() => {
            let every = if input["replace_all"] == true { "\nEverywhere in the file.\n" } else { "" };
            let rest = others(input, &["file_path", "old_string", "new_string", "replace_all"]);
            let change = marked("-", field("old_string")) + &marked("+", field("new_string")) + every + &rest;
            (format!("Wants to edit {}", field("file_path")), change)
        }
        "Patch" if input["diff"].is_string() => {
            let files: Vec<&str> =
                input["files"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let title = match files.as_slice() {
                [file] => format!("Wants to change {file}"),
                files => format!("Wants to change {} files", files.len()),
            };
            let rest = others(input, &["files", "diff", "description"]);
            (title, field("diff").trim_end().to_string() + "\n" + &rest)
        }
        tool => (format!("Wants to use {tool}"), serde_json::to_string_pretty(input).unwrap_or_default()),
    };
    (exposed(&title).replace('\n', " "), exposed(&body))
}

/// Shows characters that would hide part of what you are asked to allow.
pub fn exposed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}' => {
                out.push_str(&format!("<U+{:04X}>", c as u32));
            }
            c if c.is_control() => out.push_str(&format!("<U+{:04X}>", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[path = "reply_tests.rs"]
mod tests;
