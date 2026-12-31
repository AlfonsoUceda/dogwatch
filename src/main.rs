mod agents;
mod app;
mod ask;
mod history_tools;
mod index;
mod notify;
mod open;
mod theme;
mod transcript;
mod tui;
mod ui;

use agents::Agent;
use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use index::Index;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode};

/// Watch over your Claude Code agents, live and past
#[derive(Parser)]
///
/// Without a command, opens the full-screen interface.
#[command(version)]
struct Cli {
    /// Claude Code executable to use
    #[arg(long, env = "DOGWATCH_CLAUDE", default_value = "claude", global = true)]
    claude: PathBuf,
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
    /// Attach to an agent, or resume a past session
    Open { id: String },
    /// Stop a background agent; its conversation is kept
    Stop { id: String },
    /// Give the answering agent its tools; `ask` starts this by itself
    #[command(hide = true)]
    HistoryTools,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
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
    let Some(command) = cli.command else { return tui::run(cli.claude, cli.notify, open_index) };
    let mut out = io::stdout().lock();
    match command {
        Cmd::Agents => {
            let agents = agents::list(&cli.claude)?;
            if agents.is_empty() {
                writeln!(out, "No agents. Start one with: claude --bg \"your prompt\"")?;
            }
            for a in agents {
                let what = a.waiting_for.as_deref().unwrap_or("");
                writeln!(
                    out,
                    "{:<12} {:<10} {:<9} {:<30} {}  {}",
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
            let (_running, output) = ask::start(&cli.claude, &index.folder, &question.join(" "), &[])?;
            // On the error stream, so that a pipe gets the answer only.
            let raw = output.answer(|step| eprintln!("{}…", one_line(&step.describe(&index), 100)))?;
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
        Cmd::Show { session, query } => {
            let index = history()?;
            let s = index.by_id(&session)?.with_context(|| format!("no session {session}"))?;
            let hit = index.matches(s.row, &query.join(" "))?.first().copied();
            for m in index.messages(s.row, hit)?.iter().filter(|m| Some(m.id) >= hit) {
                writeln!(out, "[{}] {}\n", m.role.as_str(), m.text)?;
            }
        }
        Cmd::Open { id } => {
            let agents = agents::list(&cli.claude)?;
            let is = |a: &&Agent| a.id.as_deref() == Some(&id);
            let cmd = match agents.iter().find(is) {
                Some(agent) => open::attach(&cli.claude, agent)?,
                None => match history()?.by_id(&id)? {
                    Some(s) => open::session(&cli.claude, &s, &agents)?,
                    None => bail!("no agent or session {id}"),
                },
            };
            drop(out);
            hand_over(cmd)?;
        }
        Cmd::Stop { id } => {
            agents::stop(&cli.claude, &id)?;
            writeln!(out, "Stopped {id}")?;
        }
    }
    Ok(())
}

fn history() -> Result<Index> {
    let mut index = open_index()?;
    index.refresh()?;
    Ok(index)
}

fn open_index() -> Result<Index> {
    let config = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => dirs::home_dir().context("no home directory")?.join(".claude"),
    };
    let projects = config.join("projects");
    Index::open(&index::default_path(&projects)?, &projects)
}

/// Replaces this process, so that Claude Code gets the terminal and its signals directly.
#[cfg(unix)]
fn hand_over(mut cmd: Command) -> Result<()> {
    use std::os::unix::process::CommandExt;
    Err(cmd.exec()).context("could not start claude")
}

#[cfg(not(unix))]
fn hand_over(mut cmd: Command) -> Result<()> {
    let status = cmd.status().context("could not start claude")?;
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
