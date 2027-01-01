---
name: testing
description: Test dogwatch by using it in a real terminal, with made-up sessions. Use after changing what dogwatch does, before a pull request, or when asked to test, try or run the app.
---

# Test dogwatch by using it

Start with the automatic tests, then use the app. Run commands from the root of the repository.

```
cargo test --locked
cargo build --release
```

## Use it with the real Claude Code, OpenCode and Codex

`scripts/sandbox.sh` runs dogwatch and the real `claude`, `opencode` and `codex` in a home of their own. A small program stands
in for the model, so it needs no account and costs nothing. Linux only. Needs tmux, python3 and
`claude`. The other two are in it when they are on your `PATH`:

```
npm install --prefix ~/.cache/dogwatch-tools @opencode/cli @openai/codex
export PATH=~/.cache/dogwatch-tools/node_modules/.bin:$PATH
```

```
s=.claude/skills/testing/scripts/sandbox.sh
$s setup                                  # uses target/release/dogwatch
$s start                                  # WIDTH=60 HEIGHT=14 in front for a small window
$s keys n "type:PERM deploy" Enter wait:8
$s keys r                                 # shows what it wants to run
$s keys y wait:4
$s paste "$(printf 'two\nlines')"
$s resize 60 14
$s run claude agents --json --all         # what Claude Code itself says
$s stop                                   # ends all its processes and deletes it
```

Each command prints the whole screen. A word in capitals in the prompt picks what the agent does:
`PERM`, `LONGCMD`, `TWOASK`, `QUESTION`, `MULTIQ`, `OPENQ`, `PLANIT`, `WRITE`, `SLOW`, `LONG`, `FAIL` and
`GIVEUP`. The top of `scripts/model.py` explains them. To test two versions at once, give each its own
`SANDBOX` folder and `PORT`. Codex refuses to run in `/tmp`, so the folder is in `~/.cache`.

Run each case with all three tools. In the prompt of a new agent, `BTab` goes to the next one:
`$s keys n BTab "type:PERM deploy" Enter wait:8`. For OpenCode and Codex, the words are `PERM`, `LONGCMD`,
`TWOASK`, `QUESTION`, `MULTIQ`, `WRITE`, `SLOW`, `LONG` and `FAIL`. Codex asks about files only outside the
project, with `WRITE OUTSIDE`, and asks questions only in plan mode.

- Permissions and choices can be answered with `r` only for agents started with `n` in dogwatch, or after
  `$s run dogwatch answers on`.
- An agent gets its final name, "label ...", some seconds after it starts. Wait before you look for it.
- `claude stop` returns before the process has ended.
- Letters after a refused `r` or `n` act as commands. Look at the screen before you type.
- Read the whole screen. Cutting it with `grep` or `head` has hidden the bug before.
- Stop only processes of the sandbox. Never use `pkill claude`, which ends the user's own agents.

- OpenCode and Codex go on when a terminal closes. `$s run opencode service stop` and
  `$s run codex app-server daemon stop` end them.

## Press random keys

```
pip install pyte pillow
python3 .claude/skills/testing/scripts/random_keys.py target/release/dogwatch --seed 1 --seconds 60 --all-tools
```

Run a few seeds side by side. It reports a crash, with its message, or a freeze.

## Cases that found bugs

Try the ones that your change can touch.

| Case | What went wrong |
| - | - |
| Window of 60x14 or smaller | A permission could be allowed without all of it on screen |
| Several pasted lines | The agent got one long line |
| `esc`, an error, or `q` while sending | Typed text or the message was lost |
| Two actions on one agent at once | A reply during a mode switch went to a copy of the agent |
| OpenCode or Codex is off, was stopped, or hangs (`kill -STOP` on its program) | Should not hide the agents of the others |
| A tool is not installed (take its link out of `bin/` in the sandbox) | Should be nowhere on screen |
| A moved agent of Codex | It stayed in its old folder in the list |
| `ctrl+z` in OpenCode or Codex | The screen stayed empty |
| `claude` hangs or fails (`DOGWATCH_CLAUDE` can point to a script that sleeps) | The app froze |
| The terminal is closed | dogwatch went on, with a busy processor |
| The binary is replaced while it runs | `r` and `a` stopped working |
| Damaged index (write rubbish into the `.db` file in `dogwatch/` of the cache folder) | dogwatch no longer started |
| Full disk (a small tmpfs as `XDG_CACHE_HOME`) | An empty history, without a reason |
| The start folder is deleted | Listing and answering failed |
| Agent in a git worktree, or a folder without trust | Wrong project, or a failed start |
| `NO_COLOR=1`, 256 colours | Search matches were not marked |
| Wide characters, emoji, accents | Backspace removed half a character |

## Report

Repeat each bug in the app after you fix it, and give it a test. Say what you used: "the real Claude
Code, OpenCode and Codex with a stand-in for the model, on Linux". That leaves real answers, desktop notifications and use
on a Mac untested, so say so when they matter.
