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
from pathlib import Path

import pyte
from PIL import Image, ImageDraw, ImageFont

COLS, ROWS = 100, 28
MINUTE, HOUR, DAY = 60, 3600, 86400
BACKGROUND, TEXT = "10161f", "d5dde8"
UP, DOWN, ESC, NEXT_MATCH = "\x1b[A", "\x1b[B", "\x1b", "\x0e"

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
    ("import-csv-orders", "checkout-api", 2 * HOUR, {"state": "failed"}, [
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
    ("Stay logged in for 30 days", "storefront", "long-sessions", 9 * DAY, [
        ("user", "Let people stay logged in for 30 days."),
        ("assistant", "I'll make the session cookie last 30 days, and renew it on each visit."),
        ("Edit", "src/auth/session.ts"),
     ]),
    ("Fix currency rounding", "checkout-api", "fix/currency", 12 * DAY, [
        ("user", "Prices in yen show two decimals."),
        ("assistant", "Fixed: the number of decimals now comes from the currency."),
     ]),
    ("Try SQLite for the cache", "storefront", "sqlite-cache", 15 * DAY, [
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


def make_changes(folder):
    """Turns a project into a git repository where an agent is at work."""
    def git(*args):
        subprocess.run(["git", "-c", "user.name=demo", "-c", "user.email=demo@example.com", *args],
                       cwd=folder, check=True, capture_output=True)

    git("init", "-b", "main")
    for step in (1, 2):
        for change in REFUND:
            if change[step] is not None:
                path = folder / change[0]
                path.parent.mkdir(exist_ok=True)
                path.write_text(change[step])
        if step == 1:
            git("add", "-A")
            git("commit", "-m", "Refunds")
            git("switch", "-c", "fix/refund-rounding")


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
                "type": "assistant", "isSidechain": subagent, "timestamp": stamp, "message": {
                    "id": f"{session}-{day}-{subagent}", "content": [],
                    "model": MODELS["haiku" if subagent else model],
                    "usage": {name: int(tokens * share) for name, share in used.items()}}}


def make_world(root):
    """Writes the transcripts and the stand-in, and returns the environment to run in."""
    now = time.time()
    home = root / "home"
    projects = home / ".claude" / "projects" / "demo"
    projects.mkdir(parents=True)

    def write(session, project, branch, at, title, messages):
        cwd = home / "code" / project
        cwd.mkdir(parents=True, exist_ok=True)
        stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(at))
        lines = [{"type": "ai-title", "aiTitle": title}]
        for kind, text in messages:
            if kind in ("user", "assistant"):
                content = [{"type": "text", "text": text}]
            else:
                key = "command" if kind == "Bash" else "file_path"
                content = [{"type": "tool_use", "name": kind, "input": {key: text}}]
                kind = "assistant"
            lines.append({"type": kind, "cwd": str(cwd), "gitBranch": branch, "timestamp": stamp,
                          "message": {"role": kind, "content": content}})
        used = list(answers(session, at))
        lines += [line for subagent, line in used if not subagent]
        (projects / f"{session}.jsonl").write_text("".join(json.dumps(l) + "\n" for l in lines))
        subagents = projects / session / "subagents"
        subagents.mkdir(parents=True)
        delegated = [line for subagent, line in used if subagent]
        (subagents / "agent-1.jsonl").write_text("".join(json.dumps(l) + "\n" for l in delegated))
        return str(cwd)

    agents = []
    for i, (name, project, ago, fields, messages) in enumerate(AGENTS):
        cwd = write(f"agent-{i}", project, "main", now - 60 * (i + 1), name, messages)
        agent = {"sessionId": f"agent-{i}", "name": name, "cwd": cwd, "kind": "background",
                 "startedAt": int((now - ago) * 1000)} | fields
        if agent["kind"] == "background":
            agent["id"] = f"bg{i}"
        agents.append(agent)
    for i, (title, project, branch, ago, messages) in enumerate(HISTORY):
        write(f"past-{i}", project, branch, now - ago, title, messages)

    make_changes(home / "code" / "checkout-api")
    (root / "agents.json").write_text(json.dumps(agents))
    claude = root / "claude"
    claude.write_text(f'#!/bin/sh\n[ "$1" = agents ] && cat "{root}/agents.json"\n')
    claude.chmod(0o755)
    return {"PATH": os.environ["PATH"], "HOME": str(home), "XDG_CACHE_HOME": str(root / "cache"),
            "CLAUDE_CONFIG_DIR": str(home / ".claude"), "DOGWATCH_CLAUDE": str(claude),
            "TERM": "xterm-256color", "COLORTERM": "truecolor", "LANG": "C.UTF-8"}


class Terminal:
    def __init__(self, binary, env):
        self.screen = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.screen)
        self.fd, child = pty.openpty()
        fcntl.ioctl(child, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        self.process = subprocess.Popen([binary], stdin=child, stdout=child, stderr=child, env=env,
                                        cwd=env["HOME"], start_new_session=True)
        os.close(child)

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

    def paint(self, screen):
        w, h, pad = self.width, self.height, self.pad
        image = Image.new("RGB", (COLS * w + 2 * pad, ROWS * h + 2 * pad), f"#{BACKGROUND}")
        draw = ImageDraw.Draw(image)
        for y in range(ROWS):
            for x in range(COLS):
                cell = screen.buffer[y][x]
                fg = TEXT if cell.fg == "default" else cell.fg
                bg = BACKGROUND if cell.bg == "default" else cell.bg
                left, top = pad + x * w, pad + y * h
                if bg != BACKGROUND:
                    draw.rectangle((left, top, left + w - 1, top + h - 1), fill=f"#{bg}")
                self.glyph(draw, cell, left, top, f"#{fg}")
        return image

    def glyph(self, draw, cell, left, top, color):
        """Draws lines and blocks by hand, so that they join up between cells."""
        w, h, c = self.width, self.height, cell.data
        middle, center = top + h // 2, left + w // 2
        thick = max(1, w // 10)
        if c in "─┬┴":
            draw.rectangle((left, middle, left + w - 1, middle + thick - 1), fill=color)
        if c in "│┬┴":
            start = middle if c == "┬" else top
            end = middle if c == "┴" else top + h - 1
            draw.rectangle((center, start, center + thick - 1, end), fill=color)
        elif c == "▌":
            draw.rectangle((left, top, left + w // 2 - 1, top + h - 1), fill=color)
        elif c.strip() and c != "─":
            font = self.bold if cell.bold else self.regular
            draw.text((left + w / 2, top + h * 0.76), c, font=font, fill=color, anchor="ms")


class Clip:
    """Presses keys and films the result, for one looping GIF."""

    def __init__(self, terminal, painter):
        self.terminal = terminal
        self.painter = painter
        self.frames = []

    def hold(self, seconds):
        self.frames.append((self.painter.paint(self.terminal.screen), int(seconds * 1000)))

    def press(self, keys, hold, settle=0.4):
        self.terminal.press(keys, settle)
        self.hold(hold)

    def type(self, text):
        for letter in text:
            self.press(letter, 0.12, 0.35)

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
    clip.hold(0.7)
    for _ in range(4):
        clip.press(DOWN, 0.6)
    for _ in range(3):
        clip.press(UP, 0.15)
    clip.press(UP, 0.6)
    clip.press("d", 1.8, 1.5)
    clip.press(ESC, 0.6)
    clip.press("/", 0.4)
    clip.type("session cookie")
    clip.press(NEXT_MATCH, 0.9)
    clip.press(NEXT_MATCH, 1.4)
    clip.press(ESC, 0.4, 0.6)
    clip.press("u", 1.2)
    clip.press("\t", 0.8)
    clip.press(DOWN, 1.8)


def diff(clip):
    clip.hold(0.7)
    clip.press("d", 1.4, 1.5)
    for _ in range(2):
        clip.press(DOWN, 0.3)
    clip.hold(1)
    clip.press("\t", 2)
    clip.press("\t", 0.8)


def search(clip):
    clip.hold(0.5)
    clip.press("/", 0.4)
    clip.type("session cookie")
    clip.hold(0.6)
    for _ in range(4):
        clip.press(NEXT_MATCH, 0.8)
    clip.press(DOWN, 1.6)


def usage(clip):
    clip.press("u", 0.8)
    clip.press(DOWN, 0.6)
    clip.press(DOWN, 0.6)
    clip.press("\t", 0.8)
    for _ in range(3):
        clip.press(DOWN, 0.8)
    clip.press(UP, 0.3)
    clip.press(UP, 1.6)


def main():
    parser = argparse.ArgumentParser(description="Records the GIFs in the README.")
    parser.add_argument("binary", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--fonts", type=Path, default=Path("/usr/share/fonts/truetype/jetbrains-mono"))
    args = parser.parse_args()
    painter = Painter(args.fonts, 18)
    for name, scene in {"demo": tour, "diff": diff, "search": search, "usage": usage}.items():
        with tempfile.TemporaryDirectory() as root:
            terminal = Terminal(args.binary.resolve(), make_world(Path(root)))
            try:
                terminal.wait(3)
                clip = Clip(terminal, painter)
                scene(clip)
                clip.save(args.out / f"{name}.gif")
            finally:
                terminal.close()


if __name__ == "__main__":
    main()
