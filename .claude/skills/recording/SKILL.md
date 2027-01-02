---
name: recording
description: Record dogwatch with made-up sessions, as a before and after video of a change or as the GIFs of the README and website. Use when asked for a video, GIF, demo or screenshot of dogwatch.
---

# Record dogwatch

Everything uses the made-up sessions in `docs/demo/record.py`, which has a temporary home and stand-ins for
`claude`, `gh` and the clipboard. `docs/demo/others.py` has the ones for OpenCode and Codex, which only
recordings that call `add_other_tools` have. Never record real sessions: the repository is public.

```
pip install pyte pillow
cargo build --release
```

It also needs the JetBrains Mono font, in `/usr/share/fonts/truetype/jetbrains-mono` or in the folder
that you pass with `--fonts`, and ffmpeg for videos.

## The GIFs of the README and website

Both show the same files in `docs/`. Each has a function in `docs/demo/record.py`.

```
mkdir -p /tmp/recordings
python3 docs/demo/record.py target/release/dogwatch /tmp/recordings --only search copy
```

Look at them before you copy them to `docs/`. All of them take about two minutes. If one fails, its
function looks for text or an agent that the new version shows elsewhere: fix the function.

For a new one, add a function and its name to `scenes` in `main`.

## A before and after video

Keep a binary of the old version, from before you change anything or from a worktree of `origin/main`.
Write the two parts in a file outside the repository:

```python
import record

def prepare(world):  # optional: more sessions, for both parts
    record.USAGE["agent-7"] = (1.0, 1, "sonnet", 0)
    cwd = world.add_session("agent-7", "infra", "main", 1798700000, "old-task", [("user", "Clean up the DNS records.")])
    world.agents["old-task"] = {"sessionId": "agent-7", "id": "bg7", "name": "old-task", "cwd": cwd,
                                "kind": "background", "startedAt": 1798700000000, "state": "done"}
    world.update_agent("old-task")  # writes the list of agents

def before(clip):
    clip.note = "BEFORE: finished agents stay in the list"
    clip.hold(2)

def after(clip):
    clip.note = "AFTER: they leave after a day"
    clip.hold(2)
    clip.press("f", 2, "AFTER: f shows them again")
```

```
python3 .claude/skills/recording/scripts/before_after.py scenes.py OLD_BINARY target/release/dogwatch before-after.mp4
```

- Name sessions `agent-N` with the id `bgN`. The stand-in for `claude --resume` expects that.
- The stand-in does not work like an agent. After a reply, call `world.agent_says` and
  `world.update_agent` yourself, then `clip.happen`, which waits for dogwatch to notice.
- Keep it under a minute, hold each step long enough to read, and say in the bar what to look at.

## Check it

Look at the result, not only at the exit code:

```
ffmpeg -i before-after.mp4 -vf "fps=1/2,scale=700:-1,tile=3x4" -frames:v 1 sheet.png
```

Videos go with the conversation or the pull request, not into the repository. Say that the sessions are
made up.
