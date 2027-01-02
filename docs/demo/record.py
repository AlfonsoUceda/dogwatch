#!/usr/bin/env python3
"""Records the GIFs in the README: the real dogwatch, showing made-up sessions.

    cargo build --release
    pip install pyte pillow
    python3 docs/demo/record.py target/release/dogwatch docs

Every session is invented in this file. dogwatch runs with a temporary home directory
and a stand-in for `claude`, so nothing from your own machine can appear. Needs the
JetBrains Mono font; pass its directory with --fonts if it is somewhere else.
"""

import argparse
import fcntl
import json
import os
import pty
import select
import struct
import subprocess
import tempfile
import termios
import time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import pyte
from PIL import Image, ImageDraw, ImageFont

COLS, ROWS = 80, 24
MINUTE, HOUR, DAY = 60, 3600, 86400
BACKGROUND, TEXT = "10161f", "d5dde8"
BAR, KEY = "1a2434", "ffc45c"
LINES = {"─": (1, 1, 0, 0), "│": (0, 0, 1, 1), "┬": (1, 1, 0, 1), "┴": (1, 1, 1, 0),
         "━": (2, 2, 0, 0), "┃": (0, 0, 2, 2), "┱": (2, 1, 0, 2), "┹": (2, 1, 2, 0),
         "┲": (1, 2, 0, 2), "┺": (1, 2, 2, 0)}
UP, DOWN, RIGHT, LEFT, ESC, NEXT_MATCH, SAVE, MODE = "\x1b[A", "\x1b[B", "\x1b[C", "\x1b[D", "\x1b", "\x0e", "\x13", "\x1b[Z"

# (name, project, started, fields of `claude agents --json`, conversation)
AGENTS = [
    ("fix-refund-rounding", "checkout-api", 12 * MINUTE,
     {"state": "blocked", "waitingFor": "permission prompt", "pid": 1}, [
        ("user", "Refunds are a cent off on split payments. Find out why and fix it."),
        ("Read", "src/refund.rs"),
        ("Bash", "cargo test refund"),
        ("assistant", "Found it. Each line is rounded, and then the sum is rounded again. "
                      "I'll round once, at the end, and add a test with three payments."),
        ("Edit", "src/refund.rs"),
        ("Edit", "tests/refund.rs"),
        ("Bash", "cargo test refund"),
        ("assistant", "All refund tests pass. I'd like to push the branch."),
     ]),
    ("upgrade-postgres-17", "infra", 41 * MINUTE,
     {"state": "blocked", "waitingFor": "input needed", "pid": 2}, [
        ("user", "Plan the upgrade of the staging database to Postgres 17."),
        ("Bash", "grep -rn postgres terraform/"),
        ("assistant", "Staging can be upgraded in place with about five minutes of downtime, "
                      "or through a replica with almost none. Which do you prefer?"),
     ]),
    ("search-index-rebuild", "storefront", 8 * MINUTE, {"state": "working", "status": "busy", "pid": 3}, [
        ("user", "Rebuild the product search index without taking search offline."),
        ("assistant", "I'll build the new index next to the old one and switch an alias when it is ready."),
        ("Read", "search/index.ts"),
        ("Edit", "search/rebuild.ts"),
        ("Bash", "npm test -- search"),
     ]),
    ("flaky-login-test", "storefront", 22 * MINUTE, {"state": "working", "status": "busy", "pid": 4}, [
        ("user", "The login test fails about one run in ten. Make it reliable."),
        ("Bash", "npx playwright test login --repeat-each 50"),
        ("assistant", "It clicks before the form is ready. I'll wait for the button to be enabled."),
     ]),
    ("docs-rewrite", "handbook", 65 * MINUTE, {"kind": "interactive", "status": "idle", "pid": 5}, [
        ("user", "Rewrite the onboarding page for people who have never used the API."),
     ]),
    ("import-csv-orders", "storefront", 2 * HOUR, {"state": "failed"}, [
        ("user", "Import the orders in fixtures/orders.csv."),
     ]),
    ("rename-env-vars", "infra", 3 * HOUR, {"state": "done"}, [
        ("user", "Give all environment variables the SHOP_ prefix."),
     ]),
]

# (title, project, branch, last used, conversation)
HISTORY = [
    ("Add webhook retries", "checkout-api", "webhook-retries", 1 * DAY, [
        ("user", "Retry failed webhooks with a growing delay."),
        ("assistant", "Webhooks are now retried five times, over about an hour."),
     ]),
    ("Why is CI slow on main", "storefront", "main", 2 * DAY, [
        ("user", "CI on main takes 20 minutes. Where does the time go?"),
        ("assistant", "Most of it is installing browsers. Caching them saves eleven minutes."),
     ]),
    ("Fix login redirect loop", "storefront", "fix/login-loop", 3 * DAY, [
        ("user", "After login some people are sent back to the login page, again and again."),
        ("assistant", "I'll look at how the session cookie is set and read."),
        ("Bash", "grep -rn setCookie src/auth"),
        ("Read", "src/auth/session.ts"),
        ("assistant", "The session cookie is saved for www.example.com, but the login page "
                      "redirects to example.com, where the browser does not send it."),
        ("Edit", "src/auth/session.ts"),
        ("assistant", "The cookie now covers both hosts, so the redirect finds the session. "
                      "I added a test that logs in on one host and lands on the other."),
        ("Bash", "npm test -- auth"),
        ("user", "Works, thanks. Open a pull request."),
     ]),
    ("Split the billing module", "checkout-api", "split-billing", 4 * DAY, [
        ("user", "Split the billing module into invoices and payments."),
        ("assistant", "Done, in three commits that each pass the tests."),
     ]),
    ("Draft release notes", "handbook", "main", 5 * DAY, [
        ("user", "Draft the release notes for version 4.2."),
        ("assistant", "Here is a draft, with the new login page first."),
     ]),
    ("Stay logged in longer", "storefront", "long-sessions", 9 * DAY, [
        ("user", "Let people stay logged in for 30 days."),
        ("assistant", "I'll make the session cookie last 30 days, and renew it on each visit."),
        ("Edit", "src/auth/session.ts"),
     ]),
    ("Fix currency rounding", "checkout-api", "fix/currency", 12 * DAY, [
        ("user", "Prices in yen show two decimals."),
        ("assistant", "Fixed: the number of decimals now comes from the currency."),
     ]),
    ("Try SQLite as a cache", "storefront", "sqlite-cache", 15 * DAY, [
        ("user", "Would SQLite be faster than files for the cache?"),
        ("assistant", "Yes, about four times faster for small entries in this test."),
     ]),
]


# What the first agent changed: (path, before, after)
REFUND = [
    ("src/refund.rs", """\
use crate::money::{round, Money};

/// Gives a refund back in the same shares as the payment.
pub fn refund(total: Money, shares: &[f64]) -> Money {
    let parts = shares.iter().map(|share| round(total * share));
    let sum = parts.sum();
    round(sum)
}
""", """\
use crate::money::{round, Money};

/// Gives a refund back in the same shares as the payment.
pub fn refund(total: Money, shares: &[f64]) -> Money {
    // Rounding each part as well loses a cent on split payments.
    let parts = shares.iter().map(|share| total * share);
    round(parts.sum())
}
"""),
    ("tests/refund.rs", None, """\
#[test]
fn three_payments_add_up() {
    let shares = [1.0 / 3.0; 3];
    assert_eq!(refund(cents(1000), &shares), cents(1000));
}
"""),
]

# What the agent gets from the scene with comments on its changes.
REVIEW = """\
I have some comments on your changes.

src/refund.rs, lines 6 to 7:
> +     let parts = shares.iter().map(|share| total * share);
> +     round(parts.sum())
Can this be one line?

tests/refund.rs, line 2:
> + fn three_payments_add_up() {
Test two payments too"""


def git(folder, *args):
    subprocess.run(["git", "-c", "user.name=demo", "-c", "user.email=demo@example.com", *args],
                   cwd=folder, check=True, capture_output=True)


def make_changes(folder):
    """Turns a project into a git repository where an agent is at work."""
    git(folder, "init", "-b", "main")
    for step in (1, 2):
        for change in REFUND:
            if change[step] is not None:
                path = folder / change[0]
                path.parent.mkdir(exist_ok=True)
                path.write_text(change[step])
        if step == 1:
            git(folder, "add", "-A")
            git(folder, "commit", "-m", "Refunds")
            git(folder, "switch", "-c", "fix/refund-rounding")


# What Claude Code can start with: (name, arguments, description), for every project and for one
SKILLS = [("release-notes", "[version]", "Write the release notes (user)")]
BUILT_IN = [("code-review", "[pull request]", "Review the current diff or a PR for bugs"),
            ("simplify", "", "Clean up the changed code"),
            ("security-review", "", "Review the changes for security problems")]
PROJECT_SKILLS = {
    "checkout-api": [("fix-issue", "[issue]", "Fix a GitHub issue and test it (project)"),
                     ("add-migration", "[change]", "Change the database safely (project)")],
    "storefront": [("new-page", "[name]", "Add a page with tests (project)")],
}


def skill_list(own):
    commands = [{"name": name, "argumentHint": hint, "description": text} for name, hint, text in SKILLS + own]
    commands += [{"name": name, "argumentHint": hint, "menuDescription": text, "builtin": True}
                 for name, hint, text in BUILT_IN]
    return json.dumps({"type": "control_response", "response": {"response": {"commands": commands}}})


# Tokens for the usage screen: session -> (millions in all, days it ran, model, part by subagents)
USAGE = {
    "agent-0": (4.2, 1, "opus", 0), "agent-1": (2.6, 1, "opus", 0.3), "agent-2": (9.8, 2, "sonnet", 0.55),
    "agent-3": (3.1, 1, "sonnet", 0), "agent-4": (1.4, 1, "opus", 0), "agent-5": (0.6, 1, "haiku", 0),
    "agent-6": (1.9, 1, "sonnet", 0), "past-0": (7.4, 3, "opus", 0.2), "past-1": (3.7, 1, "sonnet", 0),
    "past-2": (12.6, 4, "opus", 0.35), "past-3": (18.3, 6, "opus", 0.4), "past-4": (0.9, 1, "haiku", 0),
    "past-5": (6.5, 3, "sonnet", 0), "past-6": (2.2, 2, "sonnet", 0), "past-7": (5.1, 4, "opus", 0.1),
}
MODELS = {"opus": "claude-opus-5-6", "sonnet": "claude-sonnet-5-6", "haiku": "claude-haiku-5-5"}


def answers(session, last):
    """Made-up answers without text that add up to the session's tokens, as (subagent, line)."""
    millions, days, model, delegated = USAGE[session]
    weights = [2 + (day * 7 + len(session) + int(millions * 10)) % 5 for day in range(days)]
    for day, weight in enumerate(weights):
        for subagent, part in ((False, 1 - delegated), (True, delegated)):
            tokens = millions * 1e6 * part * weight / sum(weights)
            if not tokens:
                continue
            used = {"cache_read_input_tokens": 0.87, "cache_creation_input_tokens": 0.09,
                    "input_tokens": 0.01, "output_tokens": 0.03}
            stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(last - day * DAY))
            yield subagent, {
                "type": "assistant", "isSidechain": subagent, "timestamp": stamp,
                **({} if model == "haiku" else {"effort": "high" if model == "opus" else "medium"}), "message": {
                    "id": f"{session}-{day}-{subagent}", "content": [],
                    "model": MODELS["haiku" if subagent else model],
                    "usage": {name: int(tokens * share) for name, share in used.items()}}}


class World:
    """A home directory with made-up sessions, and a stand-in for `claude` that lists the agents."""

    def __init__(self, root):
        self.root = root
        self.home = root / "home"
        self.projects = self.home / ".claude" / "projects" / "demo"
        self.projects.mkdir(parents=True)
        now = time.time()

        self.agents = {}
        for i, (name, project, ago, fields, messages) in enumerate(AGENTS):
            cwd = self.add_session(f"agent-{i}", project, "main", now - 60 * (i + 1), name, messages)
            agent = {"sessionId": f"agent-{i}", "name": name, "cwd": cwd, "kind": "background",
                     "startedAt": int((now - ago) * 1000)} | fields
            if agent["kind"] == "background":
                agent["id"] = f"bg{i}"
            self.agents[name] = agent
        for i, (title, project, branch, ago, messages) in enumerate(HISTORY):
            self.add_session(f"past-{i}", project, branch, now - ago, title, messages)
        self.checkout = self.home / "code" / "checkout-api"
        make_changes(self.checkout)

        self.update_agent("fix-refund-rounding")
        claude = root / "claude"
        self.next = root / "next"
        self.next.mkdir()
        # Only projects with a folder for Claude Code are asked about.
        for project, own in PROJECT_SKILLS.items():
            (self.home / "code" / project / ".claude").mkdir()
            (root / f"{project}.skills").write_text(skill_list(own))
        (root / "no.skills").write_text(skill_list([]))
        claude.write_text(f'''#!/bin/sh
case "$1" in
-p) for last; do :; done
    file="{root}/$(basename "$last").skills"
    [ -f "$file" ] || file="{root}/no.skills"
    cat "$file" ;;
agents) cat "{root}/agents.json" ;;
attach) exec bash "{root}/attach" "$2" ;;
stop) exec python3 "{root}/stop.py" "$2" ;;
--bg) mv "{self.next}"/*.jsonl "{self.projects}" && mv "{self.next}/agents.json" "{root}" && cat "{self.next}/id" ;;
--resume) case "$*" in *"-- /cd "*) mv "{self.next}/agents.json" "{root}" ;; esac
    echo "backgrounded · bg${{2#agent-}}" ;;
esac
''')
        claude.chmod(0o755)
        # As after `dogwatch answers on`, which dogwatch would offer otherwise.
        hook = {"type": "command", "command": "dogwatch", "args": ["hook", "/made-up/dogwatch/requests"]}
        (self.home / ".claude" / "settings.json").write_text(
            json.dumps({"hooks": {"PermissionRequest": [{"hooks": [hook]}]}}))
        # An agent that was stopped has no process, which dogwatch waits for.
        (root / "stop.py").write_text(f'''import json, os, sys
agents = json.load(open("{root}/agents.json"))
for agent in agents:
    if agent.get("id") == sys.argv[1]:
        agent.pop("pid", None)
with open("{root}/agents.stopped", "w") as file:
    json.dump(agents, file)
os.replace("{root}/agents.stopped", "{root}/agents.json")
''')
        # An open agent shows its mode below the prompt, and shift+tab goes to the next one.
        (root / "attach").write_text(f'''stty raw -echo
names=("⏵⏵ accept edits on" "⏸ plan mode on" "⏵⏵ auto mode on" "⏸ manual mode on")
at=$(cat "{root}/$1.mode" 2>/dev/null || echo 0)
while printf '\\033[2J\\033[H> \\r\\n%s' "${{names[at]}}" && read -rsn3; do
    at=$(((at + 1) % 4))
    echo $at > "{root}/$1.mode"
done
''')
        # A stand-in for GitHub's tool too, which knows the pull requests in `pulls`.
        self.pulls, tools = root / "pulls", root / "bin"
        self.pulls.mkdir()
        tools.mkdir()
        gh = tools / "gh"
        gh.write_text(f'#!/bin/sh\ncat "{self.pulls}/${{3##*/}}" 2>/dev/null && exit\n'
                      'echo "no pull requests found" >&2\nexit 1\n')
        gh.chmod(0o755)
        # And for the clipboard, to show what was copied.
        self.clipboard = root / "clipboard"
        xclip = tools / "xclip"
        xclip.write_text(f'#!/bin/sh\ncat > "{self.clipboard}"\n')
        xclip.chmod(0o755)
        self.env = {
            "PATH": f"{tools}:{os.environ['PATH']}", "HOME": str(self.home), "XDG_CACHE_HOME": str(root / "cache"),
            "CLAUDE_CONFIG_DIR": str(self.home / ".claude"), "DOGWATCH_CLAUDE": str(claude),
            "DISPLAY": ":0", "TERM": "xterm-256color", "COLORTERM": "truecolor", "LANG": "C.UTF-8"}

    def add_session(self, session, project, branch, at, title, messages):
        cwd = self.home / "code" / project
        cwd.mkdir(parents=True, exist_ok=True)
        self.append(session, [{"type": "ai-title", "aiTitle": title}])
        self.say(session, messages, str(cwd), branch, at)
        used = list(answers(session, at))
        self.append(session, [line for subagent, line in used if not subagent])
        self.append(session, [{"type": "permission-mode", "permissionMode": "acceptEdits"}])
        subagents = self.projects / session / "subagents"
        subagents.mkdir(parents=True)
        delegated = [line for subagent, line in used if subagent]
        (subagents / "agent-1.jsonl").write_text("".join(json.dumps(l) + "\n" for l in delegated))
        return str(cwd)

    def prepare_agent(self, name, project, *messages):
        """The agent that appears when dogwatch starts one."""
        session = f"agent-{len(self.agents)}"
        cwd = str(self.home / "code" / project)
        self.agents[name] = {"sessionId": session, "id": f"bg{len(self.agents)}", "name": name, "cwd": cwd,
                             "kind": "background", "startedAt": int(time.time() * 1000), "state": "working",
                             "status": "busy", "pid": 1}
        self.say(session, messages, cwd, "main", time.time())
        (self.projects / f"{session}.jsonl").rename(self.next / f"{session}.jsonl")
        (self.next / "agents.json").write_text(json.dumps(list(self.agents.values())))
        (self.next / "id").write_text(f"backgrounded · {self.agents[name]['id']}\n")

    def prepare_move(self, name, project):
        """Where the agent is once dogwatch has moved it."""
        self.agents[name].update(cwd=str(self.home / "code" / project), state="working", status="idle", pid=7)
        (self.next / "agents.json").write_text(json.dumps(list(self.agents.values())))

    def append(self, session, lines):
        with open(self.projects / f"{session}.jsonl", "a") as file:
            file.write("".join(json.dumps(line) + "\n" for line in lines))

    def say(self, session, messages, cwd, branch, at):
        stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(at))
        lines = []
        for kind, text in messages:
            if kind in ("user", "assistant"):
                content = [{"type": "text", "text": text}]
            else:
                key = "command" if kind == "Bash" else "file_path"
                content = [{"type": "tool_use", "name": kind, "input": {key: text}}]
                kind = "assistant"
            lines.append({"type": kind, "cwd": cwd, "gitBranch": branch, "timestamp": stamp,
                          "message": {"role": kind, "content": content}})
        self.append(session, lines)

    def agent_says(self, name, *messages):
        agent = self.agents[name]
        self.say(agent["sessionId"], messages, agent["cwd"], "main", time.time())

    def work(self, name, *lines, subagent=None):
        """Tools as Claude Code writes them down, with what shows that one runs or has ended. Each line is
        (kind, seconds ago, ...): a `call` has an id, a tool and its input, a `result` has an id and facts."""
        session = self.agents[name]["sessionId"]
        for kind, ago, *about in lines:
            stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - ago))
            line = {"timestamp": stamp, "cwd": self.agents[name]["cwd"], "isSidechain": bool(subagent)}
            if kind == "call":
                call, tool, tool_input = about
                block = {"type": "tool_use", "id": call, "name": tool, "input": tool_input}
                line |= {"type": "assistant", "message": {
                    "id": f"{session}-{call[0]}", "stop_reason": "tool_use", "content": [block]}}
            elif kind == "result":
                call, facts = about
                block = {"type": "tool_result", "tool_use_id": call, "content": "ok"}
                line |= {"type": "user", "toolUseResult": facts, "message": {"content": [block]}}
            else:
                end = {"stop_reason": "end_turn", "id": f"{session}-{about[0]}"} if kind == "assistant" else {}
                line |= {"type": kind, "message": {"content": [{"type": "text", "text": about[0]}]} | end}
            file = f"{session}/subagents/agent-{subagent}" if subagent else session
            self.append(file, [line])

    def add_subagent(self, name, subagent, call, *lines):
        session = self.agents[name]["sessionId"]
        about = self.projects / session / "subagents" / f"agent-{subagent}.meta.json"
        about.write_text(json.dumps({"toolUseId": call}))
        self.work(name, *lines, subagent=subagent)

    def update_pull(self, number, title, state="OPEN", check=None):
        """`check` is how the only check ended, or None while it runs."""
        run = {"name": "test", "status": "COMPLETED" if check else "IN_PROGRESS", "conclusion": check or ""}
        new = self.root / "pull.new"
        new.write_text(json.dumps({"number": number, "url": f"https://github.com/example/pull/{number}",
                                   "title": title, "state": state, "isDraft": False,
                                   "closedAt": None, "statusCheckRollup": [run]}))
        new.rename(self.pulls / str(number))

    def link_pull(self, name, number, title, **fields):
        """What Claude Code notes down when an agent opens a pull request."""
        self.update_pull(number, title, **fields)
        agent = self.agents[name]
        url = f"https://github.com/example/{Path(agent['cwd']).name}/pull/{number}"
        self.append(agent["sessionId"], [{"type": "pr-link", "prNumber": number, "prUrl": url}])

    def update_agent(self, name, **fields):
        self.agents[name].update(fields)
        new = self.root / "agents.new"
        new.write_text(json.dumps(list(self.agents.values())))
        new.rename(self.root / "agents.json")


    def ask(self, binary, name, tool, tool_input):
        """Runs dogwatch's hook the way Claude Code does when an agent needs an answer."""
        request = {"session_id": self.agents[name]["sessionId"], "tool_name": tool, "tool_input": tool_input}
        hook = subprocess.Popen([binary, "hook", self.root / "cache" / "dogwatch" / "requests"],
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                env=self.env | {"CLAUDE_CODE_ENTRYPOINT": "cli"})
        hook.stdin.write(json.dumps(request).encode())
        hook.stdin.close()
        waiting = "input needed" if tool == "AskUserQuestion" else "permission prompt"
        self.update_agent(name, state="blocked", status="waiting", waitingFor=waiting)
        return hook

    def answered(self, name, *messages):
        self.agent_says(name, *messages)
        self.update_agent(name, state="working", status="busy", waitingFor=None)


class Terminal:
    def __init__(self, binary, env):
        self.screen = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.screen)
        self.fd, child = pty.openpty()
        fcntl.ioctl(child, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        self.process = subprocess.Popen([binary], stdin=child, stdout=child, stderr=child, env=env,
                                        cwd=env["HOME"], start_new_session=True)
        os.close(child)
        # dogwatch asks where the cursor is when it takes the terminal back.
        self.screen.write_process_input = lambda answer: os.write(self.fd, answer.encode())

    def wait(self, seconds):
        end = time.time() + seconds
        while (left := end - time.time()) > 0:
            if select.select([self.fd], [], [], left)[0]:
                self.stream.feed(os.read(self.fd, 65536))

    def press(self, keys, settle=0.4):
        os.write(self.fd, keys.encode())
        self.wait(settle)

    def close(self):
        os.write(self.fd, b"\x03")
        self.process.wait(timeout=5)


class Painter:
    def __init__(self, fonts, size):
        self.regular = ImageFont.truetype(str(fonts / "JetBrainsMono-Regular.ttf"), size)
        self.bold = ImageFont.truetype(str(fonts / "JetBrainsMono-Bold.ttf"), size)
        self.width = round(self.regular.getlength("M"))
        self.height = round(size * 1.32)
        self.pad = size

    def paint(self, screen, key, note, mouse=None):
        """The screen, with a bar below it for the key just pressed and what is going on."""
        w, h, pad = self.width, self.height, self.pad
        bottom, bar = ROWS * h + 2 * pad, 2 * h
        image = Image.new("RGB", (COLS * w + 2 * pad, bottom + bar), f"#{BACKGROUND}")
        draw = ImageDraw.Draw(image)
        draw.rectangle((0, bottom, image.width, image.height), fill=f"#{BAR}")
        left, middle = pad + w, bottom + bar // 2
        if key:
            width = (len(key) + 2) * w
            draw.rounded_rectangle((left, middle - h * 0.7, left + width, middle + h * 0.7), 8, f"#{KEY}")
            draw.text((left + width / 2, middle), key, font=self.bold, fill=f"#{BACKGROUND}", anchor="mm")
            left += width + w
        draw.text((left, middle), note, font=self.regular, fill=f"#{TEXT}", anchor="lm")
        for y in range(ROWS):
            for x in range(COLS):
                cell = screen.buffer[y][x]
                fg = TEXT if cell.fg == "default" else cell.fg
                bg = BACKGROUND if cell.bg == "default" else cell.bg
                left, top = pad + x * w, pad + y * h
                if bg != BACKGROUND:
                    draw.rectangle((left, top, left + w - 1, top + h - 1), fill=f"#{bg}")
                self.glyph(draw, cell, left, top, f"#{fg}")
        if mouse:
            x, y = pad + (mouse[0] + 0.5) * w, pad + (mouse[1] + 0.5) * h
            arrow = [(0, 0), (0, 17), (4, 13), (7, 20), (10, 19), (7, 12), (12, 12)]
            points = [(x + dx * w / 10, y + dy * w / 10) for dx, dy in arrow]
            draw.polygon(points, fill="#ffffff", outline="#000000")
        return image

    def glyph(self, draw, cell, left, top, color):
        """Draws lines and blocks by hand, so that they join up between cells."""
        w, h, c = self.width, self.height, cell.data
        middle, center = top + h // 2, left + w // 2
        thick = max(1, w // 10)
        # Which way a line goes from the middle of its cell: left, right, up and down; 2 is heavy.
        line = LINES.get(c)
        if line:
            x = [(left, center + thick - 1), (center, left + w - 1)]
            y = [(top, middle + thick - 1), (middle, top + h - 1)]
            for (start, end), weight in zip(x, line[:2]):
                if weight:
                    draw.rectangle((start, middle - thick * (weight - 1), end, middle + thick - 1), fill=color)
            for (start, end), weight in zip(y, line[2:]):
                if weight:
                    draw.rectangle((center - thick * (weight - 1), start, center + thick - 1, end), fill=color)
        elif c == "▌":
            draw.rectangle((left, top, left + w // 2 - 1, top + h - 1), fill=color)
        elif "\u2800" <= c <= "\u28ff":
            # The font has no braille, which the spinner is made of.
            for bit, (column, row) in enumerate([(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)]):
                if (ord(c) - 0x2800) >> bit & 1:
                    x, y = left + w * (0.3 + 0.4 * column), top + h * (0.27 + 0.16 * row)
                    draw.ellipse((x - w / 9, y - w / 9, x + w / 9, y + w / 9), fill=color)
        elif c.strip():
            font = self.bold if cell.bold else self.regular
            draw.text((left + w / 2, top + h * 0.76), c, font=font, fill=color, anchor="ms")


class Clip:
    """Presses keys and films the result, for one looping GIF."""

    def __init__(self, terminal, painter, world):
        self.terminal = terminal
        self.painter = painter
        self.world = world
        self.frames = []
        self.key = self.note = ""
        self.mouse = None

    def hold(self, seconds):
        image = self.painter.paint(self.terminal.screen, self.key, self.note, self.mouse)
        self.frames.append((image, int(seconds * 1000)))

    def press(self, keys, hold, note=None, settle=0.4):
        self.key = NAMES.get(keys, keys)
        self.note = self.note if note is None else note
        self.terminal.press(keys, settle)
        self.hold(hold)

    def type(self, text):
        self.key = ""
        for letter in text:
            self.terminal.press(letter, 0.35)
            self.hold(0.12)

    def drag(self, start, end, hold, note):
        """Drags the mouse from the start of one text on screen to the end of another."""
        find = lambda text: next((row.index(text), y) for y, row in enumerate(self.terminal.screen.display)
                                 if text in row)
        (x, y), (to_x, to_y) = find(start), find(end)
        to_x += len(end) - 1
        self.key, self.note, self.mouse = "", note, (x, y)
        self.hold(0.8)
        self.terminal.press(f"\x1b[<0;{x + 1};{y + 1}M", 0.1)
        steps = 12
        for step in range(1, steps + 1):
            self.mouse = (round(x + (to_x - x) * step / steps), round(y + (to_y - y) * step / steps))
            self.terminal.press(f"\x1b[<32;{self.mouse[0] + 1};{self.mouse[1] + 1}M", 0.1)
            self.hold(0.09)
        self.terminal.press(f"\x1b[<0;{to_x + 1};{to_y + 1}m")
        self.hold(hold)
        self.mouse = None

    def pasted(self, hold):
        """Shows what is on the clipboard now."""
        self.key = "paste"
        text = self.world.clipboard.read_text()
        self.note = text if len(text) < 68 else text[:66] + "…"
        self.note = self.note.replace("\n", "\\n")
        self.hold(hold)

    def happen(self, hold, note, wait=2.6):
        """Films what dogwatch shows after something changed. Leaves out the wait for its refresh."""
        self.key, self.note = "", note
        self.terminal.wait(wait)
        self.hold(hold)

    def save(self, path):
        # One palette with the colours of all frames, so that they do not flicker.
        colors = {color for image, _ in self.frames for _, color in image.getcolors(1 << 24)}
        swatch = Image.new("RGB", (len(colors), 1))
        swatch.putdata(sorted(colors))
        palette = swatch.quantize(255, method=Image.Quantize.MAXCOVERAGE)
        first, *rest = [f.quantize(palette=palette, dither=Image.Dither.NONE) for f, _ in self.frames]
        first.save(path, save_all=True, append_images=rest, duration=[ms for _, ms in self.frames],
                   loop=0, optimize=True)


def tour(clip):
    world = clip.world
    clip.press(DOWN, 0.5, "look at each agent")
    clip.press(DOWN, 0.6)
    for message in [("Bash", "npm run search:rebuild"),
                    ("assistant", "The new index has all 48,210 products. Comparing results with the old one."),
                    ("Bash", "npm run search:compare"),
                    ("assistant", "Both give the same results. Switching the alias now."),
                    ("Bash", "npm run search:switch")]:
        world.agent_says("search-index-rebuild", message)
        clip.happen(0.7, "it keeps working while you watch")
    world.agent_says("flaky-login-test", ("assistant", "50 runs in a row pass. Can I push the fix?"))
    world.update_agent("flaky-login-test", state="blocked", status="waiting", waitingFor="permission prompt")
    clip.happen(1.3, "another agent needs you, so it moves up")
    clip.press(UP, 0.4, "go to it")
    clip.press(UP, 1.5)
    clip.press("h", 1.2, "your past sessions, by day")
    clip.press("/", 0.5, "search them")
    clip.type("session cookie")
    clip.press(NEXT_MATCH, 0.8, "next match")
    clip.press(NEXT_MATCH, 1.2)
    clip.press(ESC, 0.8, "back to the history", 0.6)
    clip.press(ESC, 0.6, "back to the agents", 0.6)
    clip.press("u", 1, "see where your tokens go")
    clip.press("\t", 0.7, "by project")
    clip.press(DOWN, 0.7)
    clip.press(DOWN, 1.5)


def diff(clip):
    world = clip.world
    source, tests = world.checkout / REFUND[0][0], world.checkout / REFUND[1][0]
    before, after = REFUND[0][1], REFUND[0][2]
    # Go back to when the agent had found the mistake and not fixed it yet.
    source.write_text(before)
    tests.unlink()
    transcript = world.projects / "agent-0.jsonl"
    transcript.write_text("".join(transcript.read_text().splitlines(keepends=True)[:5]))
    world.update_agent("fix-refund-rounding", state="working", status="busy", waitingFor=None)
    clip.terminal.wait(2.6)
    clip.hold(0.5)
    source.write_text(before.replace("round(total * share)", "total * share"))
    clip.press("d", 1.2, "see what the agent changed", 1.5)
    for text in (before.replace("round(total * share)", "total * share")
                 .replace("    let sum = parts.sum();\n    round(sum)\n", "    round(parts.sum())\n"), after):
        source.write_text(text)
        clip.happen(0.9, "the diff follows the agent as it works")
    lines = REFUND[1][2].splitlines(keepends=True)
    for count in range(1, len(lines) + 1):
        tests.write_text("".join(lines[:count]))
        clip.happen(0.5, "it adds a test")
        clip.press(DOWN, 0.4)
    git(world.checkout, "add", "-A")
    git(world.checkout, "commit", "-m", "Round refunds once")
    clip.happen(1.5, "the agent commits")
    clip.press("\t", 1.8, "back to the list, with the diff beside it")


def review(clip):
    world, name = clip.world, "fix-refund-rounding"
    source, tests = world.checkout / REFUND[0][0], world.checkout / REFUND[1][0]
    world.agent_says(name, ("assistant", "Refunds are rounded once now, and a new test covers three payments."))
    world.update_agent(name, state="done", status="idle", waitingFor=None)
    clip.terminal.wait(2.6)
    world.update_agent(name)
    clip.press("d", 1.8, "an agent is done: look at what it changed", 2)
    clip.press("v", 1, "choose a line")
    for _ in range(7):
        clip.press(DOWN, 0.2)
    clip.press("v", 0.8, "or several")
    clip.press(DOWN, 1)
    clip.press("\r", 0.6, "write what you think of them")
    clip.type("Can this be one line?")
    clip.hold(0.8)
    clip.press("\r", 1)
    clip.press(RIGHT, 0.8, "comment on as much as you like")
    clip.press(DOWN, 0.4)
    clip.press("\r", 0.5)
    clip.type("Test two payments too")
    clip.hold(0.8)
    clip.press("\r", 1.2)
    clip.press("s", 1.5, "send it all to the agent", 1)
    world.agent_says(name, ("user", REVIEW), ("assistant", "I'll shorten it and add a test with two payments."))
    world.update_agent(name, state="working", status="busy")
    clip.happen(1, "it gets to work")
    short = "    round(shares.iter().map(|share| total * share).sum())\n"
    before, _, _ = REFUND[0][2].partition("    let parts")
    source.write_text(before + short + "}\n")
    clip.happen(1.5, "it makes the first change")
    two = REFUND[1][2].replace("three", "two").replace("1.0 / 3.0; 3", "0.5; 2").replace("1000", "999")
    tests.write_text(REFUND[1][2] + "\n" + two)
    clip.happen(2, "and the second one")
    clip.press("d", 3, "the conversation has your comments")


def projects(clip):
    world = clip.world
    storefront = world.home / "code" / "storefront"
    git(storefront, "init", "-b", "main")
    git(storefront, "commit", "--allow-empty", "-m", "Start")
    git(storefront, "worktree", "add", ".claude/worktrees/flaky")
    world.update_agent("flaky-login-test", cwd=str(storefront / ".claude/worktrees/flaky"))
    world.update_agent("upgrade-postgres-17", state="working", status="busy", waitingFor=None)
    clip.terminal.wait(2.6)
    clip.note = "agents grouped by state"
    clip.hold(1.5)
    clip.press("p", 2, "group them by project")
    for _ in range(4):
        clip.press(DOWN, 0.6, "look at each agent")
    clip.press(DOWN, 1.8, "this one is in a git worktree of storefront")
    world.agent_says("flaky-login-test", ("assistant", "50 runs in a row pass. Can I push the fix?"))
    world.update_agent("flaky-login-test", state="blocked", status="waiting", waitingFor="permission prompt")
    clip.happen(2.5, "it needs you, so its project moves up")
    clip.press("p", 1.5, "back to grouping by state")


def copy(clip):
    clip.world.update_agent("fix-refund-rounding", state="working", status="busy", waitingFor=None)
    clip.world.agent_says("fix-refund-rounding", ("assistant",
        "You can check it yourself. This runs only the new test:\n\n"
        "    export RUST_BACKTRACE=1\n    cargo test --test refund"))
    clip.terminal.wait(2.6)
    clip.note = "the conversation is next to the list"
    clip.hold(1.2)
    clip.drag("All refund tests", "push the branch.", 1.5, "drag over any piece of it, which copies it")
    clip.pasted(2.8)
    clip.terminal.press(ESC)
    clip.terminal.press(ESC)
    clip.press("\r", 1, "or with the keys: enter goes to the conversation")
    clip.press(LEFT, 1, "choose a message")
    clip.press(LEFT, 1)
    clip.press("y", 1.5, "copy all of it")
    clip.pasted(2.2)
    clip.press(" ", 1.2, "start here to choose several")
    for _ in range(7):
        clip.press(UP, 0.45, "scroll, and it grows message by message")
    clip.hold(1)
    clip.press("y", 1.5, "copy all of them")
    clip.pasted(2.8)
    clip.terminal.press(ESC)
    for _ in range(3):
        clip.press(RIGHT, 0.5, "go to the last one")
    clip.press("v", 1.2, "choose lines in it")
    for _ in range(3):
        clip.press(DOWN, 0.4, "go to the first one")
    clip.press("v", 0.8, "mark from here")
    clip.press(DOWN, 1)
    clip.press("y", 1.5, "copy them")
    clip.pasted(3)


def pulls(clip):
    world = clip.world
    index, login, refund = "Rebuild the search index", "Wait for the login form", "Round refunds once"
    world.link_pull("rename-env-vars", 88, "Prefix the variables", state="MERGED", check="SUCCESS")
    world.link_pull("search-index-rebuild", 129, index)
    world.link_pull("flaky-login-test", 131, login)
    clip.terminal.wait(5)
    clip.note = "each agent shows its pull request"
    clip.hold(3)
    clip.press(DOWN, 0.4, "select one to see its title")
    clip.press(DOWN, 2)
    clip.press(UP, 0.4)
    clip.press(UP, 1, "this agent has no pull request yet")
    world.update_agent("fix-refund-rounding", state="working", status="busy", waitingFor=None)
    world.agent_says("fix-refund-rounding", ("Bash", "gh pr create --fill"))
    world.link_pull("fix-refund-rounding", 214, refund)
    clip.happen(3, "it opens one, and the checks start", 5)
    # Pull requests with running checks are looked up every 20 seconds.
    world.update_pull(214, refund, check="SUCCESS")
    world.update_pull(131, login, check="FAILURE")
    clip.happen(3.5, "its checks pass, and the ones of flaky-login-test fail", 25)
    world.update_pull(129, index, state="MERGED", check="SUCCESS")
    clip.happen(3.5, "search-index-rebuild is merged", 25)
    clip.press("o", 3, "open the pull request in your browser")


def pick_project(clip):
    """Picks the project of the selected agent, which is the second one in the list."""
    clip.press("\t", 0.8, "pick the project")
    clip.press(DOWN, 0.6)
    clip.press("\r", 1)


def folders(clip):
    world = clip.world
    (world.home / "code" / "loyalty-app").mkdir()
    clip.hold(1)
    clip.press("n", 1, "start a new agent")
    clip.type("Fix the broken links")
    clip.hold(0.6)
    clip.press("\t", 2, "pick its project, the last used come first")
    clip.note = "type part of the name"
    clip.type("hand")
    clip.hold(1)
    clip.press("\r", 1.5, "pick it")
    world.prepare_agent("fix-broken-links", "handbook", ("user", "Fix the broken links"),
                        ("Bash", "npx linkinator docs/"))
    clip.press("\r", 1.2, "start it", 1)
    clip.happen(1.5, "the agent is working there")
    clip.press("n", 0.8, "start another one")
    clip.type("Set up the tests")
    clip.press("\t", 1, "in a project without any sessions yet")
    clip.note = "type or paste its path"
    clip.type("~/code/loyalty-app")
    clip.hold(1)
    clip.press("\r", 1.5, "pick it")
    world.prepare_agent("set-up-tests", "loyalty-app", ("user", "Set up the tests"), ("Bash", "ls"))
    clip.press("\r", 1.2, "start it", 1)
    clip.happen(2.5, "both agents are working")


def move(clip):
    world, name = clip.world, "rename-env-vars"
    clip.terminal.press("p")
    clip.terminal.press("G")
    while name not in clip.terminal.screen.display[2]:
        clip.terminal.press(UP)
    clip.hold(1.5)
    clip.press("m", 2, "move this agent to another project")
    clip.note = "type part of the name"
    clip.type("check")
    clip.hold(0.8)
    world.prepare_move(name, "checkout-api")
    clip.press("\r", 0.6, "move it", 0.2)
    clip.happen(2.5, "it is listed in its new project, with its conversation")
    clip.press("r", 1, "tell it what to do there")
    clip.type("Do the same here")
    clip.hold(0.6)
    clip.press("\r", 0.8, "send it")
    world.answered(name, ("user", "Do the same here"), ("Bash", "grep -rn 'env::var' src/"))
    clip.happen(3, "it works there, and remembers what it did before")


def prompts(clip):
    world = clip.world
    task = "Fix the failing tests"
    # Two prompts are there from before.
    clip.terminal.press("n")
    for text in ("Update the dependencies", "Review this branch for bugs"):
        for letter in "\x15" + text + SAVE:
            clip.terminal.press(letter, 0.02)
    clip.terminal.press(ESC, 0.6)

    clip.hold(1)
    clip.press("n", 1.5, "start a new agent")
    clip.note = "type a task that you repeat"
    clip.type(task)
    clip.hold(0.6)
    clip.press(SAVE, 2, "save it for next time")
    world.prepare_agent("fix-failing-tests", "checkout-api", ("user", task), ("Bash", "cargo test"))
    pick_project(clip)
    clip.press("\r", 1.2, "start it", 1)
    clip.happen(1.5, "the agent is working")

    for _ in range(2):
        clip.press(DOWN, 0.5, "later, in another project")
    clip.press("n", 1, "start a new agent")
    clip.press(DOWN, 0.8, "go through your saved prompts")
    clip.press(DOWN, 0.8)
    clip.press(DOWN, 1.2)
    clip.note = "add details if you like"
    clip.type(" in search")
    clip.hold(0.6)
    pick_project(clip)
    world.prepare_agent("fix-search-tests", "storefront", ("user", task + " in search"),
                        ("Bash", "npm test -- search"))
    clip.press("\r", 1.2, "start it", 1)
    clip.happen(2.5, "both agents are working")


def skills(clip):
    world = clip.world
    clip.hold(1)
    clip.press("n", 1.2, "start a new agent")
    pick_project(clip)
    clip.press("/", 2, "/ lists your skills and the project's", 0.8)
    for _ in range(3):
        clip.press(DOWN, 0.6, "go through them")
    clip.note = "or type part of a name"
    clip.type("fix")
    clip.hold(1)
    clip.press("\r", 1.8, "pick it, and see what it needs")
    clip.type("128")
    clip.hold(0.8)
    world.prepare_agent("fix-issue-128", "checkout-api", ("user", "/fix-issue 128"),
                        ("Bash", "gh issue view 128"),
                        ("assistant", "The receipt shows the wrong time zone. I'll write a test for it first."),
                        ("Edit", "tests/receipt.rs"))
    clip.press("\r", 1.2, "start it", 1)
    clip.happen(3.5, "the agent follows the skill")


def replies(clip):
    world, binary = clip.world, clip.terminal.process.args[0]
    refund, postgres, login, index = (
        "fix-refund-rounding", "upgrade-postgres-17", "flaky-login-test", "search-index-rebuild")
    hooks = [
        world.ask(binary, refund, "Bash", {
            "command": "git push -u origin fix/refund-rounding", "description": "Push the finished fix"}),
        world.ask(binary, postgres, "AskUserQuestion", {"questions": [{
            "question": "How should I upgrade staging?", "header": "Upgrade", "multiSelect": False,
            "options": [{"label": "In place", "description": "Five minutes of downtime"},
                        {"label": "Through a replica", "description": "Almost no downtime, takes an hour"}]}]})]
    clip.terminal.wait(2.6)
    clip.note = "two agents need you"
    clip.hold(2)
    clip.press("r", 3, "answer without opening the agent")
    clip.press("y", 1.2, "allow the command, once", 1)
    world.answered(refund, ("Bash", "git push -u origin fix/refund-rounding"),
                   ("assistant", "Pushed. I'll open a pull request now."))
    clip.happen(2.2, "it carries on")
    clip.press("g", 1.2, "the next one asks a question")
    clip.press("r", 2.5, "answer it")
    clip.press("2", 1.5, "choose an option, or type your own answer")
    clip.press("\r", 1.2, "send", 1)
    world.answered(postgres, ("assistant", "Through a replica, then. I'll set it up."))
    clip.happen(1.8, "it carries on")
    hooks.append(world.ask(binary, index, "Bash", {
        "command": "npm run search:delete-index -- products_v1", "description": "Delete the old search index"}))
    clip.happen(1.2, "another agent wants to delete something")
    clip.press("g", 1.2, "go to it")
    clip.press("r", 2.5, "see what it wants")
    clip.press("n", 0.8, "say no, and why")
    clip.type("Keep it until Monday")
    clip.hold(0.8)
    clip.press("\r", 1.2, "send", 1)
    world.answered(index, ("assistant", "I'll keep the old index and remind you on Monday."))
    clip.happen(2, "it does something else instead")
    world.agent_says(login, ("assistant", "Fixed: 50 runs in a row pass. The signup test has the same "
                                          "problem. Should I fix that one too?"))
    world.update_agent(login, state="blocked", status="idle")
    clip.happen(1.2, "this one asks in its own words")
    clip.press("g", 2, "go to it")
    clip.press("r", 0.8, "reply")
    clip.type("Yes, in the same branch")
    clip.hold(0.8)
    clip.press("\r", 1.2, "send", 1)
    world.answered(login, ("user", "Yes, in the same branch"), ("assistant", "On it."))
    clip.happen(2.5, "nobody is waiting for you any more")
    for hook in hooks:
        hook.wait(timeout=5)


def line(clip):
    world, name = clip.world, "search-index-rebuild"
    clip.hold(0.8)
    clip.press(DOWN, 0.3, "go to an agent that is working")
    clip.press(DOWN, 1.2)
    clip.press("r", 1.5, "write to an agent that is still working")
    clip.type("Then update the docs")
    clip.hold(1)
    clip.press("\r", 2.5, "your message waits in line", 1)
    world.agent_says(name, ("Bash", "npm run search:rebuild"))
    clip.happen(1.5, "the agent works on")
    clip.press(ESC, 0.5, "think of something else", 0.6)
    clip.press("r", 1.2)
    clip.type(", and open a pull request")
    clip.hold(1)
    clip.press("\r", 1.8, "back in line", 1)
    world.agent_says(name, ("assistant", "The new index is live, and search never went down."))
    world.update_agent(name, state="done", status="idle")
    clip.happen(1.8, "the agent finishes")
    clip.happen(1.5, "and your message goes out by itself", 5.5)
    world.agent_says(name, ("user", "Then update the docs, and open a pull request"))
    world.update_agent(name, state="working", status="busy")
    clip.happen(1.5, "and your message goes out by itself")
    world.agent_says(name, ("assistant", "I'll describe the new index, then open the pull request."),
                     ("Edit", "docs/search.md"))
    clip.happen(3, "it goes straight on with that")


def subagents(clip):
    world, name = clip.world, "flaky-login-test"
    server = {"command": "npm run dev", "run_in_background": True}
    world.work(name, ("call", 250, "a1", "Bash", server), ("result", 250, "a1", {"backgroundTaskId": "dev"}),
               ("call", 65, "b1", "Bash", {"command": "npx playwright test login"}))
    clip.press(DOWN, 0.3, "go to an agent that is working")
    clip.press(DOWN, 0.3)
    clip.press(DOWN, 0.5, settle=1.5)
    clip.note = "see what it runs, and for how long"
    clip.hold(1)
    for _ in range(2):
        clip.terminal.wait(1)
        clip.hold(1)
    tasks = [("b", "Find tests that click early"), ("c", "Check the signup form"), ("d", "Read the test reports")]
    world.work(name, ("result", 0, "b1", {}),
               *(("call", 0, f"e{i}", "Agent", {"description": task, "subagent_type": "Explore"})
                 for i, (_, task) in enumerate(tasks)))
    world.add_subagent(name, "b", "e0", ("user", 0, "Find every test that clicks before the form is ready."),
                       ("call", 0, "a1", "Grep", {"pattern": "click("}))
    world.add_subagent(name, "c", "e1", ("user", 0, "Does the signup form have the same problem?"),
                       ("call", 0, "a1", "Read", {"file_path": "src/auth/signup.tsx"}))
    world.add_subagent(name, "d", "e2", ("user", 0, "Which tests failed in the last 20 runs?"),
                       ("call", 0, "a1", "Bash", {"command": "ls reports/"}))
    clip.happen(3, "its subagents, with what each one does", 3.5)
    world.work(name, ("result", 0, "e2", {}))
    world.work(name, ("result", 0, "a1", {}), ("assistant", 0, "Six tests click before the form is ready."),
               ("call", 0, "b1", "Read", {"file_path": "tests/cart.spec.ts"}), subagent="b")
    clip.happen(2.5, "one has finished")
    clip.press("s", 3, "open the first one", 1)
    world.work(name, ("result", 0, "b1", {}), ("assistant", 0, "The cart has it too. That makes seven."),
               ("call", 0, "c1", "Grep", {"pattern": "toBeEnabled"}), subagent="b")
    clip.happen(3, "follow its conversation")
    clip.press("s", 2.5, "go to the next one", 1)
    clip.press(ESC, 1.5, "back to Claude", 1)
    world.work(name, ("result", 0, "e0", {}), ("result", 0, "e1", {}),
               ("assistant", 0, "All eight now wait for the form. 50 runs in a row pass."))
    world.update_agent(name, state="done")
    clip.happen(4, "it has finished, and its server is still running", 4)


def history(clip):
    clip.hold(1)
    clip.press("h", 1.5, "your past sessions, by day")
    for _ in range(2):
        clip.press(RIGHT, 0.8, "go to the next day")
    clip.press("\r", 1, "read the conversation")
    for _ in range(6):
        clip.press(UP, 0.25, "scroll through it")
    clip.press(ESC, 0.8, "back to the list")
    clip.press("/", 0.5, "search from here too")
    clip.type("yen")
    clip.hold(1.2)
    clip.press(ESC, 1.2, "what you found stays selected", 0.6)
    clip.press(ESC, 1.5, "back to the agents", 0.6)


def search(clip):
    clip.press("/", 0.5, "search every past session")
    clip.type("session cookie")
    clip.hold(0.4)
    for _ in range(4):
        clip.press(NEXT_MATCH, 0.7, "next match")
    clip.press(DOWN, 1, "next session")
    clip.press("\x15", 0.3, "search for something else")
    clip.type("rounding")
    clip.press(DOWN, 1.2, "next session")


def modes(clip):
    clip.hold(0.8)
    clip.press(DOWN, 0.5, "look at each agent")
    clip.press(DOWN, 1.4, "its branch, model, effort and mode are above the conversation")
    clip.press(MODE, 1.2, "switch its mode")
    clip.press(DOWN, 0.9, "plan mode")
    clip.press("\r", 0.6, "")
    clip.happen(2, "it keeps working, without editing anything")
    for _ in range(4):
        clip.press(DOWN, 0.3, "go to one that is done")
    clip.press(MODE, 0.8, "switch its mode")
    clip.press(DOWN, 0.3)
    clip.press(DOWN, 0.8, "auto mode")
    clip.press("\r", 0.6, "")
    clip.happen(2.2, "it starts its next task in that mode")


def usage(clip):
    clip.press("u", 0.8, "tokens by session")
    for _ in range(3):
        clip.press(DOWN, 0.5)
    clip.press("\t", 0.7, "by project")
    for _ in range(3):
        clip.press(DOWN, 0.7)
    clip.press(UP, 0.4)
    clip.press(UP, 0.5)
    clip.press("\r", 1, "the sessions of one project")
    clip.press(DOWN, 0.6)
    clip.press(DOWN, 1.4)


NAMES = {UP: "↑", DOWN: "↓", RIGHT: "→", LEFT: "←", ESC: "esc", NEXT_MATCH: "ctrl+n", "\t": "tab", "\r": "enter",
         "\x15": "ctrl+u", SAVE: "ctrl+s", MODE: "shift+tab", " ": "space"}


def film(name, scene, binary, painter, out):
    with tempfile.TemporaryDirectory() as root:
        world = World(Path(root))
        terminal = Terminal(binary, world.env)
        try:
            terminal.wait(3)
            clip = Clip(terminal, painter, world)
            scene(clip)
            clip.save(out / f"{name}.gif")
        finally:
            terminal.close()


def main():
    parser = argparse.ArgumentParser(description="Records the GIFs in the README.")
    parser.add_argument("binary", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--fonts", type=Path, default=Path("/usr/share/fonts/truetype/jetbrains-mono"))
    parser.add_argument("--only", nargs="+", help="names of the GIFs to record, instead of all")
    args = parser.parse_args()
    scenes = {"copy": copy, "demo": tour, "diff": diff, "folders": folders, "history": history, "line": line,
              "modes": modes, "move": move,
              "projects": projects, "prompts": prompts, "pulls": pulls, "replies": replies, "review": review, "skills": skills, "search": search,
              "subagents": subagents, "usage": usage}
    with ProcessPoolExecutor() as pool:
        films = [pool.submit(film, name, scene, args.binary.resolve(), Painter(args.fonts, 22), args.out)
                 for name, scene in scenes.items() if not args.only or name in args.only]
        for done in films:
            done.result()


if __name__ == "__main__":
    main()
