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
| `a` | Ask a question about your past sessions |
| `n` | Start a background agent |
| `l`, `x` | Show an agent's logs, or stop it (asks first) |
| `tab` | Switch between the list and the conversation |
| `?`, `q` | Help, quit. Agents keep running when you quit |

The same things work from scripts:

```
dogwatch agents              # agents, the ones that need you first
dogwatch history login test  # past sessions containing all of these words
dogwatch show <session> [words]
dogwatch ask "how did I fix that login bug?"
dogwatch open <id>           # attach to an agent, or resume a past session
dogwatch stop <id>
```

An agent that is open in another terminal can be read but not opened, because Claude Code
has no way to attach to it.

## Ask your history

Press `a` and ask something like "why did we drop Redis?". Claude Code searches your past
sessions, reads the parts it needs, and answers with numbered sources. With the question
field empty, `enter` resumes the selected source. Follow-up questions remember the earlier ones.

It runs on your own Claude Code sign-in and counts towards your usage. The parts it reads are
sent to Claude, as they were in the original sessions. It can only search and read this
history: it has no access to your files, your shell or your other MCP servers. The question
and the answer are not saved.

## Install

Install with `cargo install --path .`. It needs Rust 1.89 or later, a C compiler for the
bundled SQLite, and the `claude` command. Use `--claude <path>` or `DOGWATCH_CLAUDE` if
`claude` is not on your `PATH`.

## How it works

| File | Does |
| - | - |
| `src/agents.rs` | Reads live agents from `claude agents --json`, the documented interface |
| `src/transcript.rs` | Parses `~/.claude/projects` transcripts. The format is internal to Claude Code, so only this file knows it |
| `src/index.rs` | Keeps a SQLite full-text index, reading only what was appended |
| `src/ask.rs` | Runs `claude -p` to answer a question, and numbers its sources |
| `src/history_tools.rs` | The two read-only MCP tools that the answering agent gets |
| `src/app.rs` | What the screen shows and what each key does |
| `src/ui.rs`, `src/theme.rs` | Draw it |
| `src/tui.rs` | Event loop, and background refresh every two seconds |
| `src/open.rs` | Chooses between attaching and resuming, so a conversation is never opened twice |

The index is a cache in your user cache directory (`dogwatch/`), readable only by you. It
holds conversation text, which can include secrets that appeared in a session. Deleting it
is safe. When Claude Code deletes a transcript (after 30 days by default, see
`cleanupPeriodDays`), it leaves the index too.

## Licence

[MIT](LICENSE)
