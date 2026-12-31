# dogwatch

Watch over your Claude Code agents from the terminal: the ones running now, and every
past session, searchable across all your projects.

**Status:** early. The commands below work; the full-screen interface is being designed.

```
dogwatch agents              # agents, the ones that need you first
dogwatch history login test  # past sessions containing all of these words
dogwatch show <session> [words]
dogwatch open <id>           # attach to an agent, or resume a past session
dogwatch stop <id>
```

Install with `cargo install --path .`. It needs Rust 1.89 or later, a C compiler for the
bundled SQLite, and the `claude` command. Use `--claude <path>` or `DOGWATCH_CLAUDE` if
`claude` is not on your `PATH`.

## How it works

| File | Does |
| - | - |
| `src/agents.rs` | Reads live agents from `claude agents --json`, the documented interface |
| `src/transcript.rs` | Parses `~/.claude/projects` transcripts. The format is internal to Claude Code, so only this file knows it |
| `src/index.rs` | Keeps a SQLite full-text index, reading only what was appended |
| `src/open.rs` | Chooses between attaching and resuming, so a conversation is never opened twice |

The index is a cache in your user cache directory (`dogwatch/`), readable only by you. It
holds conversation text, which can include secrets that appeared in a session. Deleting it
is safe. When Claude Code deletes a transcript (after 30 days by default, see
`cleanupPeriodDays`), it leaves the index too.
