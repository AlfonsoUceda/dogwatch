# dogwatch

A terminal app in Rust that shows live agents of Claude Code, OpenCode and Codex, and searches past
sessions. The
[README](README.md) describes every feature and key, and its "How it works" table says what each
file in `src/` does. Each file also starts with a comment about its job.

## Before a pull request

```
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

CI runs these on Linux, the tests also on macOS, and checks that the code builds with the
`rust-version` in `Cargo.toml`. It skips changes to only documentation and skills.

Skills in `.claude/skills/` for the rest. If your tool does not load them, read their `SKILL.md`:

- **testing**: after a change to what dogwatch does, use it in a real terminal. Most bugs so far
  were found that way and not by the tests.
- **performance**: after a change to refreshing, drawing, the index or search.
- **recording**: to show a change in a video, or to record the README again.
- **website**: after any change that people can see, before you call it finished.

## Rules

- **This repository is public.** Never put real session names, prompts, transcripts, paths or
  account details in code, tests, recordings, commits or pull requests. Make them up, as
  `docs/demo/record.py` does.
- **Never touch the real thing in a test.** Use a temporary home, and a stand-in for the tool or for
  the model. `src/fake.rs` and `docs/demo/others.py` stand in for OpenCode and Codex. Real agents cost the user's tokens, and stopping one loses its work.
- **Nothing is allowed by mistake.** A permission can be granted only after every line of it was on
  screen.
- **Typed text is never lost,** not by `esc`, an error, or quitting while it is being sent.
- **The screen never waits.** `src/app.rs` and the drawing do no slow work. Anything that runs
  a program or talks to OpenCode or Codex goes on another thread, and can hang or fail.

## Where things go

- What differs between the tools goes through `src/tool.rs`. A tool that is not installed shows up nowhere.
- Live agents of Claude Code come only from `claude agents --json`, and those of OpenCode and Codex from
  their background programs. Do not read the state files of a tool, other than to find that program.
- Looking at agents never starts a background program. Starting, writing to or changing one can.
- Only `src/transcript.rs` knows the format of transcripts, and `src/rollout.rs` that of Codex. Both
  change between versions.
- The index is a cache that can be deleted at any time. The archive is not: it can hold the only copy
  of a session.
- A new key goes in `src/app.rs`, the help in `src/ui_help.rs`, the footer in `src/ui.rs` and the
  keys table of the README. A new file goes in the README's "How it works" table.
- Every fix gets a test that fails without it. `src/ui_tests.rs` draws screens and compares their text.
  `tests/cli.rs` runs the real binary. Say in the pull request what has no test.

## Writing

Use plain, short sentences in the app, the docs, commits and pull requests. Say what changes for the
person who uses dogwatch, such as "Keep the lines of a message to an agent". Avoid jargon and dashes.
