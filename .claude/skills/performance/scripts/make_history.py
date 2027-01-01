#!/usr/bin/env python3
"""Makes up a Claude Code history to measure dogwatch with. Nothing in it is real.

usage: make_history.py DIR

DIR/many  244 sessions, about 447 MB, in 12 projects, and 20 agents (3 of them working)
DIR/long  one session of 1,500 long answers, 65 MB, and its working agent
DIR/repo  a git repository with a diff of 24,000 lines, for the diff view
DIR/claude  stands in for Claude Code: answers `claude agents` with DIR/<name>/agents.json
"""
import json, multiprocessing, os, random, subprocess, sys, time
from datetime import datetime, timezone

DIR = os.path.abspath(sys.argv[1])
letters = "abcdefghijklmnoprstuvw"
WORDS = ["".join(random.Random(i).choices(letters, k=random.Random(i).randint(3, 10))) for i in range(20000)]


def session_id(n):
    return f"{n:08x}-0000-4000-8000-{n:012x}"


def path(name, n):
    return f"{DIR}/{name}/config/projects/-work-p{n % 12}/{session_id(n)}.jsonl"


def session(n):
    r = random.Random(n)
    words = lambda k: " ".join(r.choices(WORDS, k=k))
    target = r.choice([0.3, 0.6, 1, 1.5, 2, 3, 5]) * 1e6
    size = i = 0
    with open(path("many", n), "w") as f:
        while size < target:
            at = datetime.fromtimestamp(1796000000 + n * 10000 + i, timezone.utc)
            line = {"parentUuid": "x" * 36, "isSidechain": False, "uuid": f"{n}-{i}", "sessionId": session_id(n),
                    "timestamp": at.strftime("%Y-%m-%dT%H:%M:%S.000Z"), "cwd": f"/work/p{n % 12}", "version": "2.1.358",
                    "gitBranch": "main"}
            k = i % 12
            if k == 0:
                line |= {"type": "user", "message": {"role": "user", "content": words(30)}}
            elif k % 2:
                text = f"**{words(5)}**\n\n{words(60)}\n\n- {words(8)}\n- `{words(4)}`"
                tool = {"type": "tool_use", "id": "t", "name": "Bash", "input": {"command": words(8)}}
                line |= {"type": "assistant", "effort": "high", "message": {
                    "id": f"m{n}-{i}", "model": "claude-opus-5-6", "role": "assistant",
                    "content": [{"type": "text", "text": text}] if k in (1, 11) else [tool],
                    "usage": {"input_tokens": 9, "output_tokens": 99, "cache_creation_input_tokens": 500,
                              "cache_read_input_tokens": 50000}}}
            else:
                output = words(r.choice([50, 200, 600, 1500]))
                line |= {"type": "user", "toolUseResult": {"stdout": output}, "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t", "content": output}]}}
            line = json.dumps(line) + "\n"
            f.write(line)
            size += len(line)
            i += 1
    return size


def long_session(n):
    r = random.Random(1)
    words = lambda k: " ".join(r.choices(WORDS, k=k))
    base = {"timestamp": "2026-12-31T10:00:00.000Z", "cwd": "/work/p3", "sessionId": session_id(n),
            "gitBranch": "main", "isSidechain": False}
    with open(path("long", n), "w") as f:
        for i in range(1500):
            text = (f"## {words(4)}\n\n{words(120)}\n\n- **{words(3)}** {words(30)}\n- `{words(4)}` {words(30)}"
                    f"\n\n{words(80)}")
            answer = {"id": f"L{i}", "model": "claude-opus-5-6", "content": [{"type": "text", "text": text}],
                      "usage": {"input_tokens": 5}}
            output = words(2700)
            result = {"content": [{"type": "tool_result", "content": output}]}
            f.write(json.dumps(base | {"type": "assistant", "message": answer}) + "\n")
            f.write(json.dumps(base | {"type": "user", "message": result, "toolUseResult": {"stdout": output}}) + "\n")


def agents(name, numbers, cwd=None):
    out = []
    for n in numbers:
        state = {"state": "working", "status": "busy", "pid": 100 + n} if n >= 241 else {"state": "done"}
        out.append({"id": f"{n:08x}", "sessionId": session_id(n), "name": f"agent {n}", "kind": "background",
                    "cwd": cwd or f"/work/p{n % 12}", "startedAt": int(time.time() * 1000) - 3600000} | state)
    with open(f"{DIR}/{name}", "w") as f:
        json.dump(out, f)


def repository():
    repo = f"{DIR}/repo"
    os.makedirs(repo)
    def write(changed):
        for n in range(60):
            with open(f"{repo}/f{n}.rs", "w") as f:
                for i in range(1000):
                    f.write('let b = "changed line here";\n' if changed and i % 5 == 0 else f"let a{i} = {i};\n")
    git = ["git", "-C", repo, "-c", "user.name=x", "-c", "user.email=x@example.com", "-c", "commit.gpgsign=false"]
    subprocess.run(git + ["init", "-q"], check=True)
    write(False)
    subprocess.run(git + ["add", "-A"], check=True)
    subprocess.run(git + ["commit", "-qm", "start"], check=True)
    write(True)


if __name__ == "__main__":
    if os.path.exists(f"{DIR}/many"):
        sys.exit(f"{DIR}/many is there already")
    for n in range(12):
        os.makedirs(os.path.dirname(path("many", n)))
    os.makedirs(os.path.dirname(path("long", 243)))
    with multiprocessing.Pool() as pool:
        sizes = pool.map(session, range(244))
    long_session(243)
    repository()
    agents("many/agents.json", range(243, 223, -1))
    agents("many/agents-in-repo.json", range(243, 223, -1), f"{DIR}/repo")
    agents("long/agents.json", [243])
    with open(f"{DIR}/claude", "w") as f:
        f.write('#!/bin/sh\necho x >> "$SPAWNS"\n[ "$1" = agents ] && exec cat "$AGENTS"\n')
    os.chmod(f"{DIR}/claude", 0o755)
    print(f"{len(sizes)} sessions, {sum(sizes) / 1e6:.0f} MB; a long one of {os.path.getsize(path('long', 243)) / 1e6:.0f} MB")
