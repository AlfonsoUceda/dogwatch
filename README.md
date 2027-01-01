<img src="docs/icon.svg" alt="" width="96" height="96">

# dogwatch

Watch over your coding agents from the terminal: the ones running now, and every past session,
searchable across all your projects. It works with Claude Code, OpenCode and Codex, and shows the
ones that you have installed.

![Watching an agent work, going to another one that needs an answer, searching past sessions and showing token usage](docs/demo.gif)

- **See who needs you.** Agents waiting for a permission or an answer come first, then the
  ones still working, then the finished ones.
- **Answer from the list.** `r` allows a command, picks an option or sends a reply, without
  opening the agent.
- **Write while they work.** Your message waits in line, and goes out when the agent finishes.
- **Stay in one place.** `enter` shows a conversation next to the list, and `r` continues it, so
  there is no need to open the agent and come back.
- **Mix your tools.** Agents of Claude Code, OpenCode and Codex share one list, with the same keys.
- **See what they changed.** `d` shows the git branch and diff of an agent's folder. Comment on
  its lines, and the agent gets all of your comments at once.
- **Follow their pull requests.** Each agent shows whether its pull request is open, passing its
  checks or merged.
- **See where your tokens go.** Usage by session and by project, with subagents, models and days.
- **Keep the past out of the way.** `h` opens your history on a screen of its own, listed by day.
- **Find that old conversation.** Search the full text of your past sessions, step through
  the matches, and continue the one you were looking for.
- **Ask your history.** "How did I fix that login bug?" gets an answer, with the sessions it
  comes from.

dogwatch is an early version. So far it has been tested with the real Claude Code, OpenCode and Codex
on Linux, with a stand-in for the model, so please
[open an issue](https://github.com/AlfonsoUceda/dogwatch/issues) if something is off.

## Install

You need Rust 1.89 or later, a C compiler (for the bundled SQLite), and at least one of these:

- [Claude Code](https://code.claude.com/docs/en/agent-view) with background agents
- [OpenCode](https://opencode.ai) 2
- [Codex](https://developers.openai.com/codex/cli), tested with version 0.180

```
cargo install --locked --git https://github.com/AlfonsoUceda/dogwatch
```

Then run `dogwatch`. If one of them is not on your `PATH`, point to it with `--claude <path>`,
`--opencode <path>` or `--codex <path>`, or with `DOGWATCH_CLAUDE`, `DOGWATCH_OPENCODE` or
`DOGWATCH_CODEX`.

## Claude Code, OpenCode and Codex

dogwatch looks for the three tools when it starts, and leaves out the ones that are not installed: their
agents, their history and their keys. With more than one, the agents share the list. The name of the tool is
at the top of each conversation.

![Allowing an agent of OpenCode to change a file, answering a question of Codex, starting an agent of Codex and searching the sessions of all three](docs/tools.gif)

There is nothing to set up. dogwatch finds the agents that you start in the terminals of OpenCode and
Codex, and you can answer and write to those here too. In the prompt of a new agent, `shift+tab` picks
the tool. What you read in the rest of this page works with all three, except for this:

| | Claude Code | OpenCode | Codex |
| - | - | - | - |
| Modes | manual, accept edits, plan, auto | build, plan | default, plan |
| Logs (`l`) | Yes | No, but dogwatch shows why an agent failed | No, but dogwatch shows why an agent failed |
| Ask your history (`a`) | Answers, and needs Claude Code | Is searched | Is searched |
| [Archive](#keep-your-history-for-good) | Yes | No | No |
| Git worktrees, and [what would be lost](#remove-an-agent) | Yes | No | No |

- **OpenCode and Codex keep their agents in a program in the background.** Looking never starts it. It
  starts when you start an agent, or write to one. While it is off, none of its agents can be at work.
- **New messages of OpenCode** join the history while its program runs. What was read before stays.
- **Removing** an agent of these two archives it there. The conversation stays in your history.
- **Some things can only be answered in the tool itself**, with `c`: a question of Codex for a password,
  and a form of OpenCode that has more than choices.
- **Codex says no without a reason.** If you type one, it gets that as your next message.
- **Agents that finished more than a day ago** are in the history only.

## Keys

| Key | Does |
| - | - |
| `enter` | Read the conversation in the right pane; `esc` goes back |
| `r` | Answer an agent that needs you, or write to any other one or to a past session |
| `c` | Open the conversation in its own tool; `ctrl+z` comes back |
| `←` `→`, `space`, `v`, `y` | In a conversation: choose a message, choose several, choose lines, copy |
| `/` | Search every conversation; `ctrl+n` and `ctrl+p` step through matches |
| `h` | Show your past sessions by day; `←` and `→` go from one day to the next |
| `a` | Ask a question about your past sessions |
| `u` | Show the tokens used, by session or by project |
| `n` | Start a background agent, from a new prompt, a saved one or a skill; `tab` picks its project, `shift+tab` its tool |
| `m` | Move an agent to another project, with its conversation |
| `shift+tab` | Switch an agent's permission mode, such as plan or accept edits |
| `p` | Group the agents by project, or by state again |
| `f` | Show the agents that finished more than a day ago, or hide them again |
| `d` | Show what an agent changed; `←` and `→` step through the files |
| `v`, `enter`, `s` | In what an agent changed: choose lines, comment on them, send all comments |
| `o` | Open the agent's pull request in the browser |
| `l` | Show the logs of an agent of Claude Code |
| `x` | Stop an agent, or remove one that has finished (asks first) |
| `tab` | Switch between the list and the conversation; in a search, keep to one project |
| `?`, `q` | Help, quit. Agents keep running when you quit |

The blue frame is around the side that the keys go to. The other side fades, except for what
needs you.

Below the name of an agent that is working is what it said or did last, as long as the whole
list fits. When it does not fit, the lines around it say how many agents are out of sight, and
how many of those need you.

`enter` works the same on agents, search results, the sources of an answer and the sessions in
the usage. In those last three, press it first to use `r` and `c` on what you are reading.

An agent of Claude Code that is open in another terminal can be read but not written to or opened, because
Claude Code has no way to attach to it. You can [answer what it asks](#answer-agents-that-you-start-elsewhere).

## Write to an agent

While you answer, the end of the conversation stays above the question, and `↑` goes further back.

`r` on an agent that is done, or on a past session, sends your next message. dogwatch continues
the conversation as a background agent, which joins the list. An agent that is still working gets
your message [when it finishes](#write-while-an-agent-works).

`enter` sends it. For a new line, press `ctrl+j`, or `alt+enter` in terminals that pass it on. Text that
you paste keeps its lines. The same goes for the prompt of a new agent.

Your message shows up right away, and a spinner below it turns for as long as the agent works. If
it could not be delivered, it goes away again, and `r` brings back what you typed.

### Write while an agent works

Press `r` on an agent that is working and send your next message. It waits in line, below the
conversation and below the name of the agent in the list, and goes out a few seconds after the agent
finishes. `r` brings it back to change it, and `esc` takes it out of the line.

![Writing to an agent that is working, adding to the message while it waits, and the message going out when the agent finishes](docs/line.gif)

- **If the agent asks you something first**, your message keeps waiting, so that it is never taken as
  the answer.
- **If the agent fails or you stop it**, your message stays there. Press `r` and `enter` to send it.
- **If you quit dogwatch**, or open an agent with `c`, messages wait until you are back.

A command that an agent left running, such as a dev server, counts as work, so your message waits for
that too. To send it right away, stop the agent with `x` first.

## Copy from a conversation

Drag the mouse over any piece of a conversation to copy it. The list beside it stays out of it,
and a sentence that takes several rows comes out as one line. Hold the mouse below or above the
conversation to keep going.

With the keyboard, press `enter` to go to the conversation. As you scroll, one message is always
chosen, `←` and `→` go from one to the next, and `y` copies it.

To copy several messages, press `space` on the first one and scroll, with the keys or the wheel, or
click on the last one. `y` copies all of them, without the tool calls in between. `shift` with an
arrow does the same, in terminals that pass it on.

For a part of a message, press `v`, go to the first line, press `v` again, go to the last one
and press `y`.

Markdown is drawn with its headings, tables and code, and copied as the agent wrote it. Inside
a code block you copy only the code, ready to paste.

![Dragging over a sentence to copy it, then copying a whole message, three messages and two lines of a command with the keys](docs/copy.gif)

While a conversation is on screen, dogwatch gets the mouse instead of your terminal. To select
the way your terminal does, hold `shift`, or `option` in iTerm2 and `fn` in the Terminal app of
macOS. Over SSH, dogwatch asks your terminal to copy, which some terminals don't allow.

## Open an agent

Only `c` leaves dogwatch. Inside the agent, `ctrl+z` brings you back, and the agent works on.

In Claude Code `←` works too, but it stops at Claude Code's own list of agents first, where `esc` gets you back to dogwatch. A past
session that you open this way becomes a background agent, under "Needs you" until you write
something in it or stop it.

Before the first agent in a folder, Claude Code asks whether you trust it, and it only asks in
its own screen. Run `claude` there once. dogwatch keeps the prompt that could not start, with
its project, and `n` brings them back.

`esc` closes the field and keeps what you typed, here and when you reply. The next `n` or `r` gives
it back; `ctrl+u` clears it. If you quit while a message is on its way, dogwatch delivers it first.

## Answer an agent that needs you

Press `r` on an agent that needs you:

- **It wants to run or change something.** dogwatch shows all of it, and says when a command would run
  outside the sandbox. `y` allows it once, and
  `n` says no, with a reason if you type one.
- **It asks a question with choices.** Press a number, or type your own answer.
- **It asks anything else.** Type your reply and press `enter`.

![Allowing a push, choosing an option, refusing a command with a reason and replying to a question, all from the list](docs/replies.gif)

You can still answer in the tool itself, with `c`. The first answer counts.

In Claude Code, use `c` to approve a plan, allow what a subagent asks for or network access from the sandbox, or stop
being asked about a command.

To deliver a typed reply to Claude Code, dogwatch stops the waiting agent and resumes it with your text. A
command that the agent left running in the background, such as a dev server, ends with that.

### Answer agents that you start elsewhere

This section is about Claude Code. Agents of OpenCode and Codex can be answered wherever you started them.

Permissions and questions with choices reach dogwatch through a
[hook](https://code.claude.com/docs/en/hooks#permissionrequest). Agents that you start with `n` have it.
To answer the ones that you start with `claude` too, in any terminal, add it to your Claude Code settings:

```
dogwatch answers on
```

Agents that are already running get it as well, from the next thing they ask. You can still answer in
their own terminal, and the first answer counts.

- **It changes one file**, `settings.json` in `~/.claude`. Everything else in it stays as it was, and
  `dogwatch answers off` takes the hook out again.
- **Scripts are left alone.** `claude -p`, and apps that run Claude Code without its terminal screen, work
  as if the hook was not there.
- **When dogwatch is closed**, Claude Code asks you as usual. What still waits when you open dogwatch can
  be answered there.
- **Before you uninstall dogwatch**, turn it off. If you forget, Claude Code still asks as usual.

## Group by project

Press `p` to list the agents under the project they work in, and `p` again to go back.
A project is a git repository with all its worktrees, or a folder outside of one. Projects
where an agent needs you come first. A project with four or more agents also shows their
states as titles. dogwatch remembers your choice.

![Pressing p to group the agents by project, then a project moving up when one of its agents needs an answer](docs/projects.gif)

## Agents that finished

An agent that is done, failed or was stopped leaves the list a day after the last message in its
conversation. The line below the list says how many have left. `f` shows them again, until you press
it once more or quit.

They stay in your history (`h`), where you can read them, search them and continue them with `r`. An
agent that you continue returns to the list. dogwatch only hides them: the
tool itself still has them, until you remove them.

## Remove an agent

`x` on an agent that has finished removes it, from the list of its tool too. The git worktree that
Claude Code made for it goes with it. The conversation stays in your history, where `r` continues it in
the project's main folder.

If the worktree has changes that are not committed, commits that are not pushed, or files that git
ignores, nothing is removed yet. dogwatch shows what you would lose. Only `ctrl+x` deletes it then, `d`
shows the changes, and any other key keeps everything. If a file changes while you decide, dogwatch
deletes nothing and you can look again. It leaves changes in a git submodule to you.

A message that waits for the agent, and comments on its changes that you did not send, go to its
conversation in your history. `r` brings them back there.

Of the files that git ignores, such as `.env`, dogwatch leaves out copies of files in the main folder
of the project, and what tools make again: packages, builds, caches and logs, such as `target`
and `node_modules`.

## Start an agent in another project

A new agent starts in the folder where you opened dogwatch. Press `tab` while you write its prompt
to pick another one. The project of the selected agent or session comes right below, and then
the ones that you used last. Type part of a name to find one.

For a project that you have not used yet, type or paste its path, such as `~/code/new-app`. Claude
Code has to [trust that folder](#open-an-agent) first.

![Finding a project by part of its name and starting an agent there, then starting another one in a new folder by its path](docs/folders.gif)

## Move an agent to another project

Press `m` on an agent and pick the project, in the same way as for a new one. The agent keeps its
conversation, and works with the settings, skills and `CLAUDE.md` of the new project from then on. It
waits there until you tell it what to do, with `r`.

Files never move. What the agent changed stays in the old project, committed or not.

- **If it has a git worktree of its own,** which Claude Code makes before a background agent edits
  a repository, a copy of the agent continues in the new project. The original stays in the old
  one, stopped and with its changes, because Claude Code would send it back to its worktree.
- **If it is working or waits for a permission,** dogwatch asks first. Moving stops what it is
  doing, along with any command that it is running.
- **If Claude Code does not trust the new folder yet,** an agent that moves asks about it: press `c`
  to answer. For a copy, run `claude` there once first.

![Picking another project for an agent that is done, and telling it there what to do next](docs/move.gif)

## Model, effort and mode

Above each conversation, dogwatch shows the git branch, the model, the effort level and the
[permission mode](https://code.claude.com/docs/en/permission-modes), as its tool last reported
them. What it did not report is left out.

Press `shift+tab` on an agent to switch its mode: manual, accept edits, plan or auto in Claude Code, and
[fewer](#claude-code-opencode-and-codex) in the other two. It takes about
a second, uses no tokens, and does not interrupt an agent that is working. The agent keeps the mode
until you switch it again.

![Switching a working agent from accept edits to plan mode, and another one to auto mode](docs/modes.gif)

- **While an agent waits for your answer**, answer it first.

The rest is about Claude Code:

- **While it works**, dogwatch refuses a switch that would pass through a mode that allows more, such
  as from accept edits to manual, which goes through auto. Wait for the agent, or stop it with `x`.
- **Auto mode** depends on your account and model. dogwatch says so when Claude Code does not offer it.
- **Bypass permissions** and **don't ask** are shown but cannot be chosen, because Claude Code sets
  them only at the start of a session.

Claude Code has no command for this, so dogwatch attaches to the agent out of sight and presses the
same key there.

## Saved prompts

Press `n` and type a task that you repeat, such as "fix the failing tests". `ctrl+s` saves it.
A prompt with several lines is saved as one.
The next time, press `n` and then `↓` to go through your saved prompts, add details if you
like, and press `enter` to start. `ctrl+d` forgets the one you are on.

![Saving a prompt and starting an agent with it, then starting another one from the saved prompt in a different project](docs/prompts.gif)

They work in every project. dogwatch keeps them in `prompts.txt`, one on each line, in your
user data directory: `~/.local/share/dogwatch/` on Linux and
`~/Library/Application Support/dogwatch/` on macOS.

## Skills

Press `n` and type `/` to start an agent with one of your
[skills](https://code.claude.com/docs/en/skills). dogwatch lists yours, the project's and the
ones that come with the tool. Go through them with `↑` and `↓` or type part of a name, press
`enter` to pick one, add what it needs, and press `enter` again to start. `ctrl+s` saves the
whole line as a prompt.

![Picking the fix-issue skill of a project from the list, adding an issue number and starting the agent](docs/skills.gif)

The list comes from the tool, without using any tokens. Skills of Claude Code plugins that only a project
turns on can be missing from it, but work if you type their full name. Looking at the list runs none of the
project's hooks or MCP servers.

## What an agent changed

Press `d` on an agent to review its work: the commits on its branch since it left the main
one, along with edits and new files that are not committed yet. The diff follows the agent
as it works, and `tab` puts it next to the list to go from one agent to the next.

![The diff of an agent growing while it fixes a rounding mistake, adds a test and commits](docs/diff.gif)

If Claude Code moved the agent into a git worktree, dogwatch shows that one. Agents that
share a folder also share its diff, and dogwatch says so. It only reads your repositories.

### Comment on it

Review the work of an agent without leaving dogwatch. In the diff, press `v` and go to a line with
`↑` and `↓`. To choose several, press `v` again on the first one, or hold `shift`. Press `enter`,
write your comment, and press `enter` again to keep it. When you have gone through everything, `s`
sends all comments to the agent in one message, each with its file, line and code. If the agent is
still working, the message goes out when it finishes.

![Commenting on two places in the diff of an agent, sending both comments, and the agent making the changes](docs/review.gif)

Comments stay with their code when the agent edits the file in the meantime, and tell you if that
code changed. `enter` on a line with a comment edits it, and leaving it empty removes it. `esc` keeps
what you typed as not finished, and only finished comments are sent. They last until you quit, and
dogwatch asks you to press `q` twice if some comments or messages were not sent.

## Pull requests

An agent with a pull request shows it below its name: open, draft, merged or closed, and whether
the checks are running, failed or passed. Select the agent to see the title too, and
press `o` to open it in your browser.

dogwatch looks this up with the [GitHub command line tool](https://cli.github.com), so install
`gh` and sign in with `gh auth login`. Without it, everything else works the same. The pull
request is the last one that Claude Code linked to the session, or else the one of the branch
that the agent's folder is on. Changes on GitHub take up to a minute to show.

![An agent opening a pull request, its checks passing, and the one of another agent being merged](docs/pulls.gif)

## History

The list on the left only has agents. Press `h` for your past sessions and the
[agents that finished](#agents-that-finished) more than a day ago, the newest first and
grouped by day, with the conversation next to them. `/` and `a` work there too, and `esc`
brings you back to the agents. A past session that you continue moves to the list of agents.

![Going through the past sessions by day, reading one, and searching for another](docs/history.gif)

## Search

Press `/` and type a few words, or the start of them. dogwatch lists the sessions that contain them all,
newest first, and opens each one at the match.

![Typing "session cookie", stepping through the highlighted matches, then searching for "rounding"](docs/search.gif)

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

## Ask your history

Press `a` and ask something like "why did we drop Redis?". Claude Code searches your past
sessions, also the ones of OpenCode and Codex, reads the parts it needs, and answers with numbered sources. With the question
field empty, `enter` shows the selected source. Follow-up questions remember the earlier
ones.

It runs on your own Claude Code sign-in and counts towards your usage. It can only search and
read this history: it has no access to your files, your shell or your other MCP servers.

## Keep your history for good

Claude Code deletes transcripts after 30 days by default. Turn on the archive to keep them:

```
dogwatch archive on
```

dogwatch then saves a compressed copy of every session that has been idle for ten minutes.
Once Claude Code deletes a session, you can still search it, read it and continue it. That
puts its transcript back in `~/.claude/projects`.

Copies are made while dogwatch is open, and whenever you search from a script, so use it at
least once within those 30 days. The archive cannot bring back what was deleted before you
turned it on. It leaves out the separate transcripts of subagents, so their tokens can go
missing from the usage of old sessions.

The history screen (`h`) shows below the list whether the archive is on, how many sessions it
holds, their size and their folder.

## Usage

Press `u` to see which sessions used the most tokens. `tab` switches to projects, `enter` on a
project shows its sessions, and `t` changes the period.

![Moving through the tokens used by each session, by each project, and by the sessions of one project](docs/usage.gif)

The numbers come from what each tool keeps, so they cover the sessions that are still there or in your
archive. The work of subagents counts towards the session that started them. Most tokens are
usually cache reads, the conversation so far being read again on each turn, which cost much less than the
others. dogwatch shows tokens, not money or how much of your plan is left.

## From scripts

```
dogwatch agents              # all agents, the ones that need you first
dogwatch history login test  # past sessions containing all of these words
dogwatch show <session> [words]
dogwatch ask "how did I fix that login bug?"
dogwatch archive [on|off]    # keep sessions for good, or see what is kept
dogwatch answers [on|off]    # answer agents that you start outside dogwatch too
dogwatch open <id>           # open an agent or a past session in its tool
dogwatch stop <id>
```

## Your data

dogwatch reads the transcripts that Claude Code keeps in `~/.claude/projects` and Codex in
`~/.codex`, and asks the background programs of OpenCode and Codex on your own computer about their agents.
It makes no other network requests of its own. If `gh` is installed and signed in, it is run to read the pull requests
of your agents from GitHub. Its search index is a cache in your user cache directory
(`dogwatch/`), readable only by you. It holds conversation text, which can include secrets
that appeared in a session. Deleting it is safe.

While an agent waits for you, what it wants to do is in a file in that folder too. The file is
deleted once you answer. dogwatch changes your Claude Code settings only when you run `dogwatch answers`.
A message that waits in line is a file in `waiting/`, in your user data
directory, until it is sent.

Asking a question is the exception: Claude Code then sends the question, and the parts of your
history that it reads, to Claude. That can include conversations with OpenCode and Codex. dogwatch does not save the question or the answer.

When Claude Code deletes a transcript, it leaves the index too, unless you turned on the
archive. The archive is off by default. It holds complete transcripts, including the output of
tools, in your user data directory. The copies are readable only by you, but not encrypted.

`dogwatch archive off` stops saving, and asks whether to delete what was saved. It tells you how
many of those are the only copy left of an old session. Unless you answer `y`, and always in a
script, everything stays. `dogwatch archive` prints the folder, where you can delete one
`.jsonl.gz` file to forget one session.

## How it works

| File | Does |
| - | - |
| `src/tool.rs` | What dogwatch asks of Claude Code, OpenCode and Codex, and which of them are installed |
| `src/opencode.rs` | Agents of OpenCode, through its background service |
| `src/codex.rs` | Agents of Codex, through its daemon |
| `src/rollout.rs`, `src/index_told.rs` | Read the conversations of Codex and OpenCode into the index |
| `src/lend.rs` | Lends the terminal to OpenCode or Codex, and takes it back on `ctrl+z` |
| `src/agents.rs` | Reads live agents of Claude Code from `claude agents --json`, the documented interface |
| `src/transcript.rs` | Parses `~/.claude/projects` transcripts. The format is internal to Claude Code, so only this file knows it |
| `src/index.rs` | Keeps a SQLite full-text index, reading only what was appended |
| `src/ask.rs` | Runs `claude -p` to answer a question, and numbers its sources |
| `src/history_tools.rs` | The two read-only MCP tools that the answering agent gets |
| `src/progress.rs` | The spinner of the commands that take a while |
| `src/archive.rs` | Keeps the optional copies of transcripts, and puts one back to resume it |
| `src/changes.rs` | Asks git what changed in an agent's folder |
| `src/review.rs` | Comments on those changes, and the message with all of them |
| `src/pulls.rs` | Asks `gh` about the pull request of each agent |
| `src/prompts.rs` | Keeps the saved prompts |
| `src/projects.rs` | Finds the project that an agent starts in or moves to |
| `src/relocate.rs` | Moves an agent to another project |
| `src/remove.rs`, `src/ui_remove.rs` | Remove an agent that has finished, and show what would be lost |
| `src/modes.rs`, `src/ui_modes.rs` | Read and switch the permission mode of an agent |
| `src/skills.rs` | Asks Claude Code which skills an agent can start with |
| `src/usage.rs`, `src/usage_ui.rs` | Add up and draw the usage screen |
| `src/app.rs` | What the screen shows and what each key does |
| `src/ui.rs`, `src/ui_changes.rs`, `src/ui_focus.rs`, `src/ui_help.rs`, `src/ui_projects.rs`, `src/ui_skills.rs`, `src/theme.rs` | Draw it |
| `src/tui.rs` | Event loop, and background refresh every two seconds, or less often while nobody uses it |
| `src/notify.rs` | Notices when an agent needs you or ends, and picks how to alert you |
| `src/markdown.rs` | Draws the Markdown of an agent, and keeps track of the text it came from |
| `src/select.rs`, `src/ui_select.rs`, `src/clipboard.rs` | Choose text in a conversation, with the keys or the mouse, and copy it |
| `src/reply.rs`, `src/ui_reply.rs` | Answer an agent: the hook, the dialog and the delivery |
| `src/everywhere.rs` | Adds the hook to your Claude Code settings, and takes it out again |
| `src/line.rs` | Keeps the messages that wait for an agent to finish, and sends them |
| `src/sent.rs` | Shows a message in its conversation until the transcript has it |
| `src/open.rs` | Opens Claude Code, attaching or resuming, so a conversation is never opened twice |

The sessions in the recordings are made up, and the waits are cut short.
`docs/demo/record.py` records them again after the interface changes.

## Licence

[MIT](LICENSE)
