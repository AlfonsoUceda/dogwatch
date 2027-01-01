#!/usr/bin/env python3
"""Stands in for the model, so that the real Claude Code, OpenCode and Codex can run without an account.

usage: model.py PORT FOLDER

A small Messages API on 127.0.0.1, with the Chat Completions API for OpenCode and the Responses API
for Codex next to it. A word in capitals in the prompt picks what the agent does:

PERM       asks to run a command          QUESTION  asks to choose one of two options
LONGCMD    asks to run 30 lines           MULTIQ    asks two questions, one with several choices
EMOJICMD   asks to run wide characters    OPENQ     asks in its own words
TWOASK     asks for two commands at once  PLANIT    asks to approve a plan
WRITE      makes a worktree and a file    FAIL      the request to the model fails
SLOW       answers for a minute or more   GIVEUP    says that it cannot do it
LONG       answers with 120 paragraphs    SERVER    leaves a command running for 25 seconds
BRIEF      answers for 10 seconds         LATEQ     the same, with a question at the end
(other)    a short answer

OpenCode and Codex know PERM, LONGCMD, TWOASK, QUESTION, MULTIQ, WRITE, SLOW, BRIEF, LONG and FAIL. Codex
asks a question only in its plan mode, and about a file only for WRITE OUTSIDE.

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
    if "past sessions with coding agents" in system:
        search = next(t for t in tools if "search" in t.lower())
        read = next(t for t in tools if t != search)
        sessions = re.findall(r"session ([\w-]{30,})", everything)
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


def other_reply(prompt, answered, tools):
    """What the model says to OpenCode or Codex: a list of texts and (tool, input). None is an error."""
    if "FAIL" in prompt:
        return None
    if answered:
        return [f"Done: {prompt[:60]}"]
    shell = next((t for t in tools if t in ("exec_command", "shell", "bash")), None)
    asks = next((t for t in tools if t in ("request_user_input", "question")), None)
    if not shell:  # OpenCode asks for a title without tools.
        said = re.findall(r"<message>\s*(.*?)\s*</message>", prompt, re.S) or [prompt]
        return [" ".join(said[0].split()[:5]) or "Session"]

    def run(command, why):
        if shell == "exec_command":
            return (shell, {"cmd": command, "sandbox_permissions": "require_escalated", "justification": why})
        return (shell, {"command": command, "description": why})

    if asks and ("QUESTION" in prompt or "MULTIQ" in prompt):
        questions = [question("Which database?", "Database", DATABASE)]
        if "MULTIQ" in prompt:
            questions = [question("Which databases?", "Databases", DATABASE, several=True),
                         question("How many replicas?", "Replicas", ["One", "Three"])]
        for i, one in enumerate(questions):
            several = one.pop("multiSelect")
            one |= {"id": f"q{i}"} if asks == "request_user_input" else {"multiple": several}
        return [(asks, {"questions": questions})]
    if "WRITE" in prompt:
        if "write" in tools:
            return [("write", {"filePath": "new_file.txt", "path": "new_file.txt", "content": "hello\nworld\n"})]
        # A file outside the project makes Codex ask.
        name = "../outside.txt" if "OUTSIDE" in prompt else "new_file.txt"
        patch = f"*** Begin Patch\n*** Add File: {name}\n+hello\n+world\n*** End Patch"
        return [(shell, {"cmd": f"apply_patch <<'EOF'\n{patch}\nEOF"})]
    for word, action in ACTIONS.items():
        if word in prompt and word in ("PERM", "LONGCMD", "TWOASK", "SLOW", "BRIEF", "LONG"):
            return [part if isinstance(part, str) else run(part[1]["command"], part[1]["description"])
                    for part in action]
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
        self.send(200, {"data": [], "models": []})

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or "{}")
        if "count_tokens" in self.path:
            return self.send(200, {"input_tokens": 1000})
        if self.path.endswith("/chat/completions"):
            return self.answer_opencode(request)
        if self.path.endswith("/responses"):
            return self.answer_codex(request)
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

    def events(self, events):
        """Streams events, each a dictionary. A number waits that many seconds."""
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        try:
            for event in events:
                if isinstance(event, (int, float)):
                    time.sleep(event)
                    continue
                kind = f"event: {event['type']}\n" if "type" in event else ""
                self.wfile.write(f"{kind}data: {json.dumps(event)}\n\n".encode())
                self.wfile.flush()
        except OSError:
            pass  # The agent was stopped halfway.

    def answer_opencode(self, request):
        """The Chat Completions API, which OpenCode uses."""
        said = [m for m in request["messages"] if m["role"] == "user"]
        prompt = text_of(said[-1]) if said else ""
        tools = [t["function"]["name"] for t in request.get("tools", [])]
        LOG.write(json.dumps({"api": "chat", "prompt": prompt[:200], "tools": tools}) + "\n")
        parts = other_reply(prompt, request["messages"][-1]["role"] == "tool", tools)
        if parts is None:
            return self.send(400, {"error": {"message": "made-up failure", "type": "invalid_request_error"}})

        def chunk(delta, reason=None, **more):
            return {"id": "chat", "object": "chat.completion.chunk", "created": 0, "model": request["model"],
                    "choices": [{"index": 0, "delta": delta, "finish_reason": reason}], **more}

        events, calls = [chunk({"role": "assistant"})], 0
        for part in parts:
            if isinstance(part, str):
                for piece in re.findall(r".{1,40}", part, re.S):
                    events += [chunk({"content": piece}), 2 if part.startswith("Working on it") else 0]
            else:
                function = {"name": part[0], "arguments": json.dumps(part[1])}
                call = {"index": calls, "id": f"call_{time.time_ns()}{calls}", "type": "function", "function": function}
                events.append(chunk({"tool_calls": [call]}))
                calls += 1
        usage = {"prompt_tokens": 54200, "completion_tokens": 300, "total_tokens": 54500,
                 "prompt_tokens_details": {"cached_tokens": 50000}}
        self.events(events + [chunk({}, "tool_calls" if calls else "stop", usage=usage)])

    def answer_codex(self, request):
        """The Responses API, which Codex uses."""
        said = [i for i in request["input"] if i.get("role") == "user"]
        text = [" ".join(c.get("text", "") for c in i["content"]) for i in said]
        text = [t for t in text if not t.lstrip().startswith("<")]
        prompt = text[-1] if text else ""
        # Codex keeps some tools in groups, and wants the name of the group back.
        groups = {t["name"]: group["name"] for group in request.get("tools", []) for t in group.get("tools", [])}
        tools = [t.get("name", t.get("type")) for t in request.get("tools", [])] + list(groups)
        answered = "output" in request["input"][-1].get("type", "")
        LOG.write(json.dumps({"api": "responses", "prompt": prompt[:200], "tools": tools}) + "\n")
        parts = other_reply(prompt, answered, tools)
        if parts is None:
            return self.send(400, {"error": {"message": "made-up failure", "type": "invalid_request_error"}})
        response = {"id": f"resp_{time.time_ns()}", "object": "response", "output": []}
        events = [{"type": "response.created", "response": response}]
        for i, part in enumerate(parts):
            one = f"{time.time_ns()}{i}"
            if isinstance(part, str):
                item = {"type": "message", "role": "assistant", "id": f"msg_{one}"}
                events.append({"type": "response.output_item.added", "output_index": i, "item": item | {"content": []}})
                for piece in re.findall(r".{1,40}", part, re.S):
                    events += [{"type": "response.output_text.delta", "item_id": item["id"], "output_index": i,
                                "content_index": 0, "delta": piece}, 2 if part.startswith("Working on it") else 0]
                item["content"] = [{"type": "output_text", "text": part, "annotations": []}]
            else:
                item = {"type": "function_call", "id": f"fc_{one}", "call_id": f"call_{one}", "name": part[0],
                        "arguments": json.dumps(part[1])}
                if part[0] in groups:
                    item["namespace"] = groups[part[0]]
            events.append({"type": "response.output_item.done", "output_index": i, "item": item})
        usage = {"input_tokens": 54200, "input_tokens_details": {"cached_tokens": 50000}, "output_tokens": 300,
                 "output_tokens_details": {"reasoning_tokens": 0}, "total_tokens": 54500}
        self.events(events + [{"type": "response.completed", "response": response | {"usage": usage}}])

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
