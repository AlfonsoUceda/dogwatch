#!/usr/bin/env python3
"""Presses random keys, clicks, pastes and changes the window size, to find crashes and freezes.

usage: random_keys.py BINARY [--seed N] [--seconds N] [--all-tools]

Uses the made-up sessions of docs/demo/record.py. The same seed tries the same keys again, but
what they hit also depends on time. Needs pyte and pillow.
"""
import argparse
import fcntl
import os
import random
import struct
import sys
import tempfile
import termios
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / "docs/demo"))
import record

SPECIAL = ["\x1b[A", "\x1b[B", "\x1b[C", "\x1b[D", "\x1b[5~", "\x1b[6~", "\x1b[H", "\x1b[F", "\r", "\t", "\x1b[Z",
           "\x1b", "\x7f", "\x15", "\x17", "\x0e", "\x0a", "\x1b[3~", "\x1b[1;5C", " "]
LETTERS = "jkpdorlmfx/hautvyzgG?nN123s é日👩"  # not q, which quits
PASTES = ["hello\nworld", "x" * 3000, "日本語\t\x07\r\n", "👩‍🚀" * 50]
SIZES = [(1, 1), (20, 5), (40, 10), (60, 14), (80, 24), (200, 60), (5, 40), (300, 3)]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--all-tools", action="store_true", help="with agents of OpenCode and Codex too")
    args = parser.parse_args()
    chance = random.Random(args.seed)
    with tempfile.TemporaryDirectory() as root:
        world = record.World(Path(root))
        if args.all_tools:
            record.add_other_agents(world)
        terminal = record.Terminal(args.binary.resolve(), world.env | {"RUST_BACKTRACE": "1"})
        # Takes the output without drawing it: pyte fails on some sizes that dogwatch must survive.
        output = bytearray()
        terminal.stream.feed = lambda data: output.extend(data)

        def resize(width, height):
            fcntl.ioctl(terminal.fd, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))

        pressed, end = [], time.time() + args.seconds
        try:
            terminal.wait(2)
            while time.time() < end and terminal.process.poll() is None:
                kind = chance.random()
                if kind < 0.45:
                    key = chance.choice(SPECIAL)
                elif kind < 0.85:
                    key = chance.choice(LETTERS)
                elif kind < 0.93:
                    button, x, y = chance.choice([0, 0, 0, 32, 64, 65, 2]), chance.randint(1, 84), chance.randint(1, 28)
                    key = f"\x1b[<{button};{x};{y}{chance.choice('Mm')}"
                elif kind < 0.96:
                    key = f"\x1b[200~{chance.choice(PASTES)}\x1b[201~"
                else:
                    resize(*chance.choice(SIZES))
                    key = ""
                pressed.append(key)
                terminal.press(key, chance.choice([0.001, 0.01, 0.02]))
                del output[:-200000]
            # Still there? Then it draws a new size.
            output.clear()
            resize(100, 30)
            terminal.wait(3)
        except OSError:
            pass  # It ended, and took its side of the terminal with it.
        alive = terminal.process.poll() is None
        print(f"seed {args.seed}: {len(pressed)} keys,", "still works" if alive and output else
              "FROZEN" if alive else f"ENDED with {terminal.process.returncode}")
        if alive and output:
            terminal.process.terminate()
            return
        print("last keys:", pressed[-12:])
        print(output[max(0, output.rfind(b"panicked") - 200):][:2000].decode(errors="replace"))
        terminal.process.kill()
        sys.exit(1)


main()
