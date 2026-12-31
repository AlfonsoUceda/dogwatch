# dogwatch

Watch over your Claude Code agents from the terminal: the ones running now, and every
past session, searchable across all your projects.

```
dogwatch
```

opens a split view: agents and history on the left, the conversation on the right. Agents
that need you come first.

| Key | Does |
| - | - |
| `enter` | Attach to the agent, or resume the past session |
| `/` | Search every conversation; `ctrl+n` and `ctrl+p` step through matches |
| `n` | Start a background agent |
| `l`, `x` | Show an agent's logs, or stop it (asks first) |
| `tab` | Switch between the list and the conversation |
| `?`, `q` | Help, quit. Agents keep running when you quit |

The same things work from scripts:

```
dogwatch agents              # agents, the ones that need you first
dogwatch history login test  # past sessions containing all of these words
dogwatch show <session> [words]
dogwatch open <id>           # attach to an agent, or resume a past session
dogwatch stop <id>
```

## Alerts

While dogwatch is open and you are in another window, it alerts you when a background
agent needs you, finishes or fails. It uses the terminal's own notifications in Ghostty,
kitty and WezTerm, and `osascript` (macOS) or `notify-send` (Linux) elsewhere. Where none
of these can work, such as most SSH sessions, it rings the terminal bell.

Choose one yourself with `--notify` or `DOGWATCH_NOTIFY`: `terminal`, `desktop`, `bell` or
`off`. On macOS, allow notifications for your terminal, or for Script Editor when
`osascript` is used, in System Settings. In tmux, `set -g focus-events on` stops alerts
while you are looking at dogwatch.

There are no alerts while you are attached to an agent, or for sessions that are open in
another terminal.

## Opening agents

An agent that is open in another terminal can be read but not opened, because Claude Code
has no way to attach to it.

Install with `cargo install --path .`. It needs Rust 1.89 or later, a C compiler for the
bundled SQLite, and the `claude` command. Use `--claude <path>` or `DOGWATCH_CLAUDE` if
`claude` is not on your `PATH`.

## How it works

| File | Does |
| - | - |
| `src/agents.rs` | Reads live agents from `claude agents --json`, the documented interface |
| `src/transcript.rs` | Parses `~/.claude/projects` transcripts. The format is internal to Claude Code, so only this file knows it |
| `src/index.rs` | Keeps a SQLite full-text index, reading only what was appended |
| `src/app.rs` | What the screen shows and what each key does |
| `src/ui.rs`, `src/theme.rs` | Draw it |
| `src/tui.rs` | Event loop, and background refresh every two seconds |
| `src/notify.rs` | Notices when an agent needs you or ends, and picks how to alert you |
| `src/open.rs` | Chooses between attaching and resuming, so a conversation is never opened twice |

The index is a cache in your user cache directory (`dogwatch/`), readable only by you. It
holds conversation text, which can include secrets that appeared in a session. Deleting it
is safe. When Claude Code deletes a transcript (after 30 days by default, see
`cleanupPeriodDays`), it leaves the index too.

## Licence

[MIT](LICENSE)
