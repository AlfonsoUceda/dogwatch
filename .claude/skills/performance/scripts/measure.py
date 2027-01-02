#!/usr/bin/env python3
"""Measures the CPU and memory of dogwatch in a terminal of 180 by 50. Linux only, as it reads /proc.

usage: measure.py DIR DOGWATCH first-read
       measure.py DIR DOGWATCH SCREEN [--long] [--busy] [--away] [--256] [--seconds N]

SCREEN is one of: list, history, usage, projects, diff, search:WORD
--long   the single long conversation instead of the 244 sessions
--busy   the working agents write a line each second
--away   waits until dogwatch counts as unused (a minute), before measuring
--256    a terminal without 24-bit colour

DIR is what make_history.py filled. Each binary gets an index of its own in DIR/index, which is
made before measuring. CPU is in percent of one processor, over the time measured.
"""
import argparse, fcntl, hashlib, json, os, pty, resource, select, shutil, signal, struct, subprocess, sys, termios
import threading, time

p = argparse.ArgumentParser(usage=__doc__)
p.add_argument("dir"), p.add_argument("dogwatch"), p.add_argument("screen")
for flag in ["long", "busy", "away", "256"]:
    p.add_argument(f"--{flag}", action="store_true", dest=f"is_{flag}")
p.add_argument("--seconds", type=float, default=12)
a = p.parse_args()
DIR, binary = os.path.abspath(a.dir), os.path.abspath(a.dogwatch)
data = f"{DIR}/{'long' if a.is_long else 'many'}"

# A busy run changes the history, which would make an idle run next to it look busy too.
lock = open(f"{data}/lock", "w")
fcntl.flock(lock, fcntl.LOCK_EX if a.is_busy else fcntl.LOCK_SH)

with open(binary, "rb") as f:
    index = f"{DIR}/index/{hashlib.sha256(f.read()).hexdigest()[:12]}-{os.path.basename(data)}"
run = f"{index}-{os.getpid()}"
agents = "agents-in-repo.json" if a.screen == "diff" else "agents.json"
env = dict(os.environ, HOME=f"{run}-home", DOGWATCH_OPENCODE="/none", DOGWATCH_CODEX="/none",
           CLAUDE_CONFIG_DIR=f"{data}/config", XDG_CACHE_HOME=index, XDG_DATA_HOME=f"{run}-data",
           DOGWATCH_CLAUDE=f"{DIR}/claude", DOGWATCH_NOTIFY="off", AGENTS=f"{data}/{agents}",
           SPAWNS=f"{run}-spawns", TERM="xterm-256color", COLORTERM="" if a.is_256 else "truecolor")
for name in ("CODEX_HOME", "XDG_STATE_HOME"):
    env.pop(name, None)
os.makedirs(f"{DIR}/index", exist_ok=True)


def read_history():
    began = time.time()
    subprocess.run([binary, "history", "-l", "1"], env=env, stdout=subprocess.DEVNULL, check=True)
    return time.time() - began


if a.screen == "first-read":
    shutil.rmtree(index, ignore_errors=True)
    took = read_history()
    used = resource.getrusage(resource.RUSAGE_CHILDREN)
    print(f"first read: {took:.1f} s, CPU {used.ru_utime + used.ru_stime:.1f} s, peak {used.ru_maxrss // 1024} MB")
    sys.exit()

read_history()
open(f"{run}-spawns", "w").close()
pid, terminal = pty.fork()
if pid == 0:
    os.chdir(DIR)
    os.execve(binary, [binary], env)
fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 180, 0, 0))


def wait(seconds):
    """Takes what dogwatch draws, which would stop it otherwise."""
    end = time.time() + seconds
    while time.time() < end:
        if select.select([terminal], [], [], 0.05)[0]:
            os.read(terminal, 1 << 20)


def cpu():
    """Seconds used by dogwatch itself, and by the programs that it started and that ended."""
    with open(f"/proc/{pid}/stat") as f:
        ticks = [int(n) / os.sysconf("SC_CLK_TCK") for n in f.read().rsplit(")", 1)[1].split()[11:15]]
    return sum(ticks[:2]), sum(ticks[2:])


def spawns():
    with open(f"{run}-spawns") as f:
        return len(f.readlines())


def write_as_agents():
    i = 0
    while True:
        for n in [243] if a.is_long else [243, 242, 241]:
            usage = {"id": f"b{time.time()}", "model": "claude-opus-5-6", "usage": {"input_tokens": 5},
                     "content": [{"type": "text", "text": f"step {i} done"}]}
            line = json.dumps({"type": "assistant", "timestamp": "2026-12-31T10:00:00Z", "message": usage})
            name = f"{n:08x}-0000-4000-8000-{n:012x}.jsonl"
            with open(f"{data}/config/projects/-work-p{n % 12}/{name}", "a") as f:
                f.write(line + "\n")
        i += 1
        time.sleep(1)


wait(5)
screen, _, word = a.screen.partition(":")
for key in {"list": "", "history": "h", "usage": "u", "projects": "u\t", "diff": "d", "search": "/" + word}[screen]:
    os.write(terminal, key.encode())
    wait(0.5)
if a.is_away:
    wait(70)
if a.is_busy:
    threading.Thread(target=write_as_agents, daemon=True).start()
wait(3)
before, started, began = cpu(), spawns(), time.time()
wait(a.seconds)
took, after = time.time() - began, cpu()
own, others = (100 * (y - x) / took for x, y in zip(before, after))
with open(f"/proc/{pid}/status") as f:
    memory = next(int(line.split()[1]) // 1024 for line in f if line.startswith("VmRSS"))
how = " ".join(w for w in ["long", "busy", "away", "256"] if getattr(a, f"is_{w}"))
print(f"{a.screen:<12} {how:<10} own CPU {own:5.1f}%  its programs {others:5.1f}%  memory {memory} MB  "
      f"lists agents {(spawns() - started) / took:.2f}/s", flush=True)
os.kill(pid, signal.SIGTERM)
wait_until = time.time() + 5
while time.time() < wait_until and os.waitpid(pid, os.WNOHANG)[0] == 0:
    time.sleep(0.05)
os.remove(f"{run}-spawns")
os._exit(0)
