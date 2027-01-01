---
name: website
description: Check whether the website, the README and their recordings still match dogwatch, and update only what is out of date. Use after any change that people can see, such as a key, a screen, a colour, an option or the install steps.
---

# Keep the website and README up to date

The website is `docs/index.html`, one page without a build step. GitHub Pages publishes `docs/` from `main`,
so **merging is publishing**. It shows the same recordings as the README, so one new GIF updates both.

## 1. List what changed

Take the changes of your branch, or everything since the docs were last checked:

```
git log --oneline -15 -- README.md docs
git log --oneline SINCE..HEAD -- src Cargo.toml
```

Read the pull requests, and keep what a person can see or do. Nothing for them changed? Say so and stop.

## 2. Compare with the real app

Check against the code and the running app, not against the description of the pull request.

| Changed | Look at |
| - | - |
| A key | The keys table and sections of the README, `kbd` in `docs/index.html`, `src/ui_help.rs` |
| A feature | Its README section. The page only when it is a main reason to use dogwatch |
| A screen or colour | The recordings, and their `alt` text in both files |
| A command or option | "From scripts" in the README, and `dogwatch --help` |
| Files, network, what is kept | "Your data" in the README, "Your history stays with you" on the page |
| Install steps, Rust version, a release | "Install" in both |
| What has been tested | The "early version" note in both |
| A source file | "How it works" in the README |

The page is a short introduction: most changes belong only in the README. Do not redesign it.

## 3. Check the recordings

Record all of them in another folder, which takes about two minutes, and compare:

```
mkdir -p /tmp/recordings
python3 docs/demo/record.py target/release/dogwatch /tmp/recordings
python3 .claude/skills/website/scripts/compare_recordings.py docs /tmp/recordings /tmp/sheet.png copy diff folders history
```

Look at the image: the two columns on the left are the old ones. Ignore times and dates. Copy only the
recordings that look different in some other way, because each one makes the repository larger. See the
**recording** skill if one fails.

## 4. Check the page

If you changed `docs/index.html`, open it at 1280, 768 and 390 pixels wide. Nothing should be cut off or
scroll sideways, and every image should load. If you changed only recordings, check their size: the
page expects 1084 by 798.

## 5. Hand it over

Use a pull request of its own, or the one of the change itself while that is still open. CI skips changes
to only docs, so your own check is the only one. Say what was out of date, what you left alone, and that
merging publishes the page.
