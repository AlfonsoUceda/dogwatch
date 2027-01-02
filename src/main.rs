mod agents;
mod app;
mod archive;
mod ask;
mod changes;
mod clipboard;
mod codex;
mod everywhere;
#[cfg(all(test, unix))]
mod fake;
mod history_tools;
mod index;
mod lend;
mod markdown;
mod modes;
mod notify;
mod open;
mod opencode;
mod progress;
mod projects;
mod prompts;
mod pulls;
mod relocate;
mod remove;
mod reply;
mod skills;
mod theme;
mod tool;
mod transcript;
mod tui;
mod ui;
mod usage;
mod usage_ui;

use agents::Agent;
use anyhow::{Context, Result, bail};
use archive::Archive;
use clap::{Parser, Subcommand, ValueEnum};
use codex::Codex;
use index::Index;
use opencode::OpenCode;
use progress::Progress;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use tool::{Tool, Tools};

/// Watch over your Claude Code, OpenCode and Codex agents, live and past
#[derive(Parser)]
///
/// Without a command, opens the full-screen interface.
#[command(version)]
struct Cli {
    /// Claude Code executable to use
    #[arg(long, env = "DOGWATCH_CLAUDE", default_value = "claude", global = true)]
    claude: PathBuf,
    /// OpenCode executable to use
    #[arg(long, env = "DOGWATCH_OPENCODE", default_value = "opencode", global = true)]
    opencode: PathBuf,
    /// Codex executable to use
    #[arg(long, env = "DOGWATCH_CODEX", default_value = "codex", global = true)]
    codex: PathBuf,
    /// How the interface alerts you when a background agent needs you, finishes or fails
    #[arg(long, env = "DOGWATCH_NOTIFY", value_enum, default_value = "auto")]
    notify: notify::Channel,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// List agents, the ones that need you first
    Agents,
    /// List past sessions from every project, newest first
    History {
        /// Only sessions that contain all of these words
        query: Vec<String>,
        /// Most sessions to print
        #[arg(short, long, default_value_t = 20)]
        limit: usize,
    },
    /// Ask a question about your past sessions, answered by Claude Code
    Ask {
        #[arg(required = true)]
        question: Vec<String>,
    },
    /// Print a past session, starting near the first match when words are given
    Show { session: String, query: Vec<String> },
    /// Keep sessions after Claude Code deletes them; without on or off, say what is kept
    ///
    /// Turning it off keeps what was saved, unless you say that it can be deleted.
    Archive { switch: Option<Switch> },
    /// Answer agents that you start outside dogwatch too; without on or off, say whether it is on
    ///
    /// This adds a hook to your Claude Code settings. Turning it off takes it out again.
    Answers { switch: Option<Switch> },
    /// Attach to an agent, or resume a past session
    Open { id: String },
    /// Stop a background agent; its conversation is kept
    Stop { id: String },
    /// Give the answering agent its tools; `ask` starts this by itself
    #[command(hide = true)]
    HistoryTools,
    /// Pass an agent's request on to dogwatch; Claude Code starts this by itself
    #[command(hide = true)]
    Hook { folder: PathBuf },
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

fn main() -> ExitCode {
    // So that new agents find it also after an update.
    let _ = agents::program();
    let result = run(Cli::parse()).or_else(|e| {
        if !index::is_damaged(&e) {
            return Err(e);
        }
        // Everything in the index comes from the transcripts.
        eprintln!("dogwatch: the search index was damaged, so it is made again");
        index::delete(&index::default_path(&projects()?)?)?;
        run(Cli::parse())
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // The reader went away, as in `dogwatch history | head`.
        Err(e) if e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) => {
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dogwatch: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let tools = Tools {
        claude: cli.claude,
        opencode: OpenCode { program: cli.opencode, service: opencode::default_service() },
        codex: Codex::new(cli.codex, codex::default_home()),
    }
    .only_installed();
    let installed = tools.installed();
    let open_index = || Ok(open_index()?.with_tools(tools.clone()).only(&installed));
    let history = || history(open_index()?);
    let Some(command) = cli.command else { return tui::run(tools.clone(), cli.notify, open_index) };
    let mut out = io::stdout().lock();
    match command {
        Cmd::Agents => {
            let agents = list_agents(&tools)?;
            if agents.is_empty() {
                writeln!(out, "No agents. Press n in dogwatch to start one.")?;
            }
            for a in agents {
                // Who has one tool needs no column for it.
                let tool = if installed.len() > 1 { format!("{:<9} ", a.tool.id()) } else { String::new() };
                let what = a.waiting_for.as_deref().unwrap_or("");
                writeln!(
                    out,
                    "{:<12} {tool}{:<10} {:<9} {:<30} {}  {}",
                    a.phase().label(),
                    a.id.as_deref().unwrap_or("-"),
                    age(a.started_at),
                    one_line(a.name.as_deref().unwrap_or("(unnamed)"), 30),
                    one_line(&a.cwd, 60),
                    one_line(what, 40),
                )?;
            }
        }
        Cmd::History { query, limit } => {
            for s in history()?.search(&query.join(" "))?.into_iter().take(limit) {
                writeln!(
                    out,
                    "{}  {:<9} {}\n    {} {}",
                    s.id,
                    age(s.updated_at),
                    one_line(&s.title, 70),
                    s.cwd,
                    s.branch
                )?;
            }
        }
        Cmd::Ask { question } => {
            let index = history()?;
            let (_running, output) = ask::start(&tools, &index.folder, &question.join(" "), &[])?;
            // On the error stream, so that a pipe gets the answer only.
            let progress = Progress::start("Looking for an answer");
            let raw =
                output.answer(|step| progress.say(&format!("{}…", one_line(&step.describe(&index), 100))))?;
            drop(progress);
            let answer = ask::number_sources(&raw, |id| matches!(index.by_id(id), Ok(Some(_))));
            writeln!(out, "{}", answer.text)?;
            for (i, id) in answer.sources.iter().enumerate() {
                if let Some(s) = index.by_id(id)? {
                    let gap = if i == 0 { "\n" } else { "" };
                    writeln!(out, "{gap}[{}] {}  {}", i + 1, s.id, one_line(&s.title, 60))?;
                }
            }
        }
        Cmd::HistoryTools => {
            drop(out);
            history_tools::serve(io::stdin().lock(), io::stdout().lock(), open_index)?;
        }
        Cmd::Hook { folder } => {
            drop(out);
            if !reply::is_watched(std::env::var("CLAUDE_CODE_ENTRYPOINT").ok().as_deref()) {
                return Ok(());
            }
            // When Claude Code ends without a word, somebody else becomes the parent.
            #[cfg(unix)]
            let wanted = {
                let parent = std::os::unix::process::parent_id();
                move || std::os::unix::process::parent_id() == parent
            };
            #[cfg(not(unix))]
            let wanted = || true;
            reply::hook(&folder, io::stdin().lock(), io::stdout().lock(), wanted)?;
        }
        Cmd::Show { session, query } => {
            let index = history()?;
            let s = index.by_any_id(&session)?.with_context(|| format!("no session {session}"))?;
            let hit = index.matches(s.row, &query.join(" "))?.first().copied();
            for m in index.messages(s.row, hit)?.iter().filter(|m| Some(m.id) >= hit) {
                writeln!(out, "[{}] {}\n", m.role.as_str(), m.text)?;
            }
        }
        Cmd::Archive { switch } => {
            let archive = open_archive()?;
            match switch {
                Some(Switch::On) => {
                    archive.turn_on()?;
                    let progress = Progress::start("Saving your sessions");
                    open_index()?.save_transcripts_with(|done, total| progress.count(done, total))?;
                }
                Some(Switch::Off) => archive.turn_off()?,
                None => {}
            }
            let (sessions, bytes) = archive.size()?;
            let state = if archive.is_on() { "on" } else { "off" };
            let plural = if sessions == 1 { "" } else { "s" };
            let size = bytes as f64 / 1e6;
            writeln!(out, "The archive is {state}. It holds {sessions} session{plural} ({size:.1} MB).")?;
            if archive.root.exists() {
                writeln!(out, "{}", archive.root.display())?;
            }
            // A script has nobody to ask, so there they stay.
            let asks = io::stdin().is_terminal() && io::stdout().is_terminal();
            if matches!(switch, Some(Switch::Off)) && sessions > 0 && asks {
                let lost = match archive.only_copies()? {
                    0 => "The originals of all of them are still there.".into(),
                    1 => "1 of them is the only copy left, and would be lost for good.".into(),
                    n => format!("{n} of them are the only copies left, and would be lost for good."),
                };
                write!(out, "\nDelete the saved session{plural}? {lost} [y/N] ")?;
                out.flush()?;
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                if matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
                    archive.delete_copies()?;
                    writeln!(out, "Deleted {sessions} saved session{plural}.")?;
                } else {
                    writeln!(out, "Nothing was deleted.")?;
                }
            }
        }
        Cmd::Answers { switch } => {
            let settings = everywhere::default_path(&projects()?);
            match switch {
                Some(Switch::On) => everywhere::turn_on(&settings)?,
                Some(Switch::Off) => everywhere::turn_off(&settings)?,
                None => {}
            }
            writeln!(out, "{}", everywhere::describe(&settings)?)?;
        }
        Cmd::Open { id } => {
            let agents = list_agents(&tools)?;
            let is = |a: &&Agent| a.id.as_deref() == Some(&id);
            let cmd = match agents.iter().find(is) {
                Some(agent) if agent.tool == Tool::Claude => open::attach(&tools.claude, agent)?,
                // Codex lists an agent in the folder where it began. The history knows where it is.
                Some(agent) if agent.tool == Tool::OpenCode => tools.command(agent.tool, &id, &agent.cwd)?,
                Some(agent) => {
                    let known = history()?.by_id(&id)?;
                    let folder = known.as_ref().map_or(agent.cwd.as_str(), |s| s.folder());
                    tools.command(agent.tool, &id, folder)?
                }
                None => {
                    let index = history()?;
                    let s = index.by_any_id(&id)?.with_context(|| format!("no agent or session {id}"))?;
                    let cmd = match s.tool {
                        Tool::Claude => open::session(&tools.claude, &s, &agents)?,
                        tool => tools.command(tool, &s.id, s.folder())?,
                    };
                    index.restore(s.row)?;
                    cmd
                }
            };
            drop(out);
            hand_over(cmd)?;
        }
        Cmd::Stop { id } => {
            let progress = Progress::start(format!("Stopping {id}"));
            // Only Claude Code gives its agents short ids, and it says what is wrong with others.
            let others = if id.len() > 8 { tools.list().agents } else { Vec::new() };
            let tool = others.iter().find(|a| a.id.as_deref() == Some(&id)).map_or(Tool::Claude, |a| a.tool);
            tools.stop(tool, &id)?;
            drop(progress);
            writeln!(out, "Stopped {id}")?;
        }
    }
    Ok(())
}

fn list_agents(tools: &Tools) -> Result<Vec<Agent>> {
    let progress = Progress::start("Looking for agents");
    let listing = tools.list();
    drop(progress);
    for (tool, why) in listing.failed {
        if tool == Tool::Claude {
            bail!(why);
        }
        eprintln!("dogwatch: {why}");
    }
    Ok(listing.agents)
}

fn history(mut index: Index) -> Result<Index> {
    let progress = Progress::start("Reading your history");
    let read = index.refresh_with(|done, total| progress.count(done, total));
    drop(progress);
    // A full disk should not get in the way of reading the history.
    match read {
        Err(e) if index::is_damaged(&e) => return Err(e),
        Err(e) => eprintln!("dogwatch: could not bring the history up to date: {e:#}"),
        Ok(_) => {}
    }
    let progress = Progress::start("Saving to the archive");
    let saved = index.save_transcripts_with(|done, total| progress.count(done, total));
    drop(progress);
    if let Err(e) = saved {
        eprintln!("dogwatch: could not save to the archive: {e:#}");
    }
    Ok(index)
}

fn projects() -> Result<PathBuf> {
    let config = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => dirs::home_dir().context("no home directory")?.join(".claude"),
    };
    Ok(config.join("projects"))
}

fn open_archive() -> Result<Archive> {
    let projects = projects()?;
    Ok(Archive::new(archive::default_root(&projects)?, &projects))
}

fn open_index() -> Result<Index> {
    let projects = projects()?;
    Ok(Index::open(&index::default_path(&projects)?, &projects)?.with_archive(open_archive()?))
}

/// Replaces this process, so that the tool gets the terminal and its signals directly.
#[cfg(unix)]
fn hand_over(mut cmd: Command) -> Result<()> {
    use std::os::unix::process::CommandExt;
    Err(cmd.exec()).with_context(|| format!("could not start {}", cmd.get_program().display()))
}

#[cfg(not(unix))]
fn hand_over(mut cmd: Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("could not start {}", cmd.get_program().display()))?;
    std::process::exit(status.code().unwrap_or(1));
}

fn one_line(text: &str, width: usize) -> String {
    let text = transcript::clean(text).replace('\n', " ");
    if text.chars().count() <= width {
        return text;
    }
    text.chars().take(width - 1).chain(['…']).collect()
}

fn age(at_ms: i64) -> String {
    let minutes = (chrono::Utc::now().timestamp_millis() - at_ms).max(0) / 60_000;
    match minutes {
        0 => "now".into(),
        1..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        _ => format!("{}d ago", minutes / 1440),
    }
}
