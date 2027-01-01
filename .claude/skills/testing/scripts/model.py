#!/usr/bin/env python3
"""Stands in for Claude's model, so that the real Claude Code can run without an account.

usage: model.py PORT FOLDER

A small Messages API on 127.0.0.1. A word in capitals in the prompt picks what the agent does:

PERM       asks to run a command          QUESTION  asks to choose one of two options
LONGCMD    asks to run 30 lines           MULTIQ    asks two questions, one with several choices
EMOJICMD   asks to run wide characters    OPENQ     asks in its own words
TWOASK     asks for two commands at once  PLANIT    asks to approve a plan
WRITE      makes a worktree and a file    FAIL      the request to the model fails
SLOW       answers for a minute or more   GIVEUP    says that it cannot do it
LONG       answers with 120 paragraphs    SERVER    leaves a command running for 25 seconds
BRIEF      answers for 10 seconds         LATEQ     the same, with a question at the end
(other)    a short answer

Each request is noted in FOLDER/model.log.
"""
import json
import re
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT, FOLDER = int(sys.argv[1]), sys.argv[2]
LOG = open(f"{FOLDER}/model.log", "a", buffering=1)


def bash(command, description):
    return ("Bash", {"command": command, "description": description})


def question(text, header, options, several=False):
    return {"question": text, "header": header, "multiSelect": several,
            "options": [{"label": label, "description": f"Use {label}"} for label in options]}


DATABASE = ["Postgres", "SQLite"]
# What the agent does first: text and tool calls.
ACTIONS = {
    "LONGCMD": [bash("\n".join(f"curl -s http://example.invalid/step{i}" for i in range(1, 31)), "Thirty steps")],
    "EMOJICMD": [bash("curl http://example.invalid/" + "👨‍👩‍👧" * 30 + "; curl http://example.invalid/END", "Emoji")],
    "TWOASK": [bash("curl -s http://example.invalid/first", "First"),
               bash("curl -s http://example.invalid/second", "Second")],
    "MULTIQ": [("AskUserQuestion", {"questions": [
        question("Which databases?", "Databases", DATABASE, several=True),
        question("How many replicas?", "Replicas", ["One", "Three"])]})],
    "QUESTION": [("AskUserQuestion", {"questions": [question("Which database?", "Database", DATABASE)]})],
    "PLANIT": [("ExitPlanMode", {"plan": "# Plan\n\n1. Look\n2. Fix"})],
    "OPENQ": ["I can keep the old API or drop it. Which one do you want?"],
    "GIVEUP": ["The premise is false. Giving up."],
    "PERM": ["I need to run a command.", bash("curl -s http://example.invalid/deploy", "Deploy")],
    "SERVER": [("Bash", {"command": "sleep 25", "description": "A server", "run_in_background": True})],
    "SLOW": ["Working on it, step by step. " * 60],
    "BRIEF": ["Working on it, step by step. " * 7],
    "LATEQ": ["Working on it, step by step. " * 7 + "Keep the old API or drop it. Which one do you want?"],
    "LONG": ["\n\n".join(f"Paragraph {i} about rounding, with **bold** and `code` text." for i in range(120))],
}


def text_of(message):
    content = message["content"]
    return content if isinstance(content, str) else " ".join(b.get("text", "") for b in content if b["type"] == "text")


def results_in(message):
    content = message["content"]
    return [] if isinstance(content, str) else [b for b in content if b["type"] == "tool_result"]


def reply(request):
    """What the model says: a list of texts and (tool, input). None is an error."""
    everything, system = json.dumps(request["messages"]), json.dumps(request.get("system", ""))
    tools = [tool["name"] for tool in request.get("tools", [])]
    users = [m for m in request["messages"] if m["role"] == "user"]
    prompts = [re.sub(r"<system-reminder>.*?</system-reminder>", "", text_of(m), flags=re.S).strip() for m in users]
    prompt = ([p for p in prompts if p] or [""])[-1]
    done = sum(len(results_in(m)) for m in users)
    LOG.write(json.dumps({"prompt": prompt[:200], "tools": len(tools), "results": done}) + "\n")

    # Requests that Claude Code makes for itself: the state, the name and the title of an agent.
    if "which of four states" in system:
        state = "blocked" if "?" in prompt[-40:] else "failed" if "Giving up" in prompt else "done"
        return [json.dumps({"state": state, "detail": "made up", "tempo": "idle",
                            "needs": "an answer" if state == "blocked" else None, "output": {}})]
    if "2-4 word lowercase label" in everything:
        said = re.findall(r'User: ."?(.*?)."?.nAgent', everything) or ["something"]
        return ["label " + " ".join(said[-1].strip('"').split()[:2]).lower()]
    if not tools:
        return [json.dumps({"title": " ".join(prompt.split()[:5]) or "Session"})]
    # `a` in dogwatch: search, read one session, answer with it as the source.
    if "past Claude Code sessions" in system:
        search = next(t for t in tools if "search" in t.lower())
        read = next(t for t in tools if t != search)
        sessions = re.findall(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}", everything)
        if done == 0:
            return [(search, {"query": prompt.split()[-1].strip("?.")})]
        if not sessions:
            return ["The history does not hold the answer."]
        return [(read, {"session": sessions[0]})] if done == 1 else [f"It is in this session. [session:{sessions[0]}]"]

    if "FAIL" in prompt:
        return None
    if "WRITE" in prompt and done < 2:
        if done == 0:
            return ["I will work in a worktree.", ("EnterWorktree", {"name": f"made-up-{time.time_ns() % 10000}"})]
        worktree = re.findall(r'/[^ "\\]*worktrees/[\w-]+', everything)
        return [("Write", {"file_path": f"{worktree[-1]}/new_file.txt", "content": "hello\nworld\n"})]
    if results_in(request["messages"][-1]):
        return [f"Done: {prompt[:60]}"]
    for word, action in ACTIONS.items():
        if word in prompt:
            return action
    return [f"This is a made-up answer to: {prompt[:80]}"]


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, code, answer):
        body = json.dumps(answer).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.send(200, {"data": []})

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or "{}")
        if "count_tokens" in self.path:
            return self.send(200, {"input_tokens": 1000})
        if "messages" not in self.path:
            return self.send(200, {})
        parts = reply(request)
        if parts is None:
            error = {"type": "invalid_request_error", "message": "made-up failure"}
            return self.send(400, {"type": "error", "error": error})
        content = [{"type": "text", "text": part} if isinstance(part, str) else
                   {"type": "tool_use", "id": f"toolu_{time.time_ns()}{i}", "name": part[0], "input": part[1]}
                   for i, part in enumerate(parts)]
        message = {"id": f"msg_{time.time_ns()}", "type": "message", "role": "assistant", "model": request["model"],
                   "content": content, "stop_sequence": None,
                   "stop_reason": "tool_use" if content[-1]["type"] == "tool_use" else "end_turn",
                   "usage": {"input_tokens": 1200, "cache_read_input_tokens": 50000,
                             "cache_creation_input_tokens": 3000, "output_tokens": 300}}
        if request.get("stream"):
            self.stream(message)
        else:
            self.send(200, message)

    def stream(self, message):
        def event(kind, **fields):
            self.wfile.write(f"event: {kind}\ndata: {json.dumps({'type': kind, **fields})}\n\n".encode())
            self.wfile.flush()

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        try:
            event("message_start", message=message | {"content": [], "stop_reason": None})
            for i, block in enumerate(message["content"]):
                if block["type"] == "text":
                    event("content_block_start", index=i, content_block={"type": "text", "text": ""})
                    wait = 2 if block["text"].startswith("Working on it") else 0
                    for piece in re.findall(r".{1,40}", block["text"], re.S):
                        event("content_block_delta", index=i, delta={"type": "text_delta", "text": piece})
                        time.sleep(wait)
                else:
                    event("content_block_start", index=i, content_block=block | {"input": {}})
                    event("content_block_delta", index=i,
                          delta={"type": "input_json_delta", "partial_json": json.dumps(block["input"])})
                event("content_block_stop", index=i)
            event("message_delta", delta={"stop_reason": message["stop_reason"], "stop_sequence": None},
                  usage={"output_tokens": 300})
            event("message_stop")
        except OSError:
            pass  # Claude Code was stopped halfway.


ThreadingHTTPServer(("127.0.0.1", PORT), Model).serve_forever()
