"""Stand-ins for the background programs of OpenCode and Codex, with made-up agents, for record.py."""

import base64
import hashlib
import json
import socket
import struct
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlsplit


def now():
    return int(time.time() * 1000)


class OpenCode:
    """Answers the requests that dogwatch makes to the service of OpenCode 2."""

    def __init__(self, home):
        self.sessions, self.messages, self.asked = {}, {}, {}
        service = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def handle_one(self):
                length = int(self.headers.get("content-length") or 0)
                body = json.loads(self.rfile.read(length) or b"null")
                url = urlsplit(self.path)
                answer = service.answer(self.command, unquote(url.path), parse_qs(url.query), body)
                data = json.dumps(answer).encode()
                self.send_response(200 if answer is not None else 404)
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_POST = do_PATCH = handle_one

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        folder = home / ".local/state/opencode"
        folder.mkdir(parents=True)
        (folder / "service.json").write_text(
            json.dumps({"url": f"http://127.0.0.1:{server.server_port}", "password": "made-up"}))

    def add(self, name, cwd, ago, *messages, state="running"):
        """`state` is running, or how it ended: succeeded, failed or interrupted."""
        at = now() - ago * 1000
        key = f"ses_{len(self.sessions)}"
        self.sessions[key] = {"id": key, "title": name, "agent": "build", "model": {"id": "kimi-k2.5"},
                              "location": {"directory": str(cwd)}, "outcome": "succeeded", "state": state,
                              "time": {"created": at, "busy": at, "idle": at, "updated": at}}
        self.messages[key] = []
        self.say(key, *messages)
        return key

    def say(self, key, *messages, state=None):
        for kind, text in messages:
            message = {"id": f"msg_{len(self.messages[key])}", "time": {"created": now(), "completed": now()}}
            if kind == "user":
                message |= {"type": "user", "text": text}
            else:
                part = {"type": "text", "text": text}
                if kind != "assistant":
                    name = "command" if kind == "shell" else "filePath"
                    part = {"type": "tool", "id": "call", "name": kind, "state": {"input": {name: text}}}
                message |= {"type": "assistant", "content": [part], "model": {"id": "kimi-k2.5"}, "agent": "build",
                            "tokens": {"input": 900, "output": 400, "reasoning": 0, "cache": {"read": 60000, "write": 0}}}
            self.messages[key].append(message)
        session = self.sessions[key]
        session["time"]["updated"] = max(now(), session["time"]["updated"] + 1)
        session["state"] = state or session["state"]
        if session["state"] != "running":
            session["outcome"] = session["state"]

    def ask(self, key, path, patch):
        """The agent asks if it may change a file."""
        self.asked[key] = {"id": "per_1", "sessionID": key, "action": "edit", "resources": [path],
                           "source": {"messageID": self.messages[key][-1]["id"], "id": "call"},
                           "metadata": {"files": [{"patch": patch}]}}

    def answer(self, method, path, query, body):
        parts = path.split("/")[3:]  # after /api/session
        if path in ("/api/skill", "/api/command"):
            return {"data": []}
        if path == "/api/session/active":
            return {"data": {k: {"type": "running"} for k, s in self.sessions.items() if s["state"] == "running"}}
        if not parts:
            newest = sorted(self.sessions.values(), key=lambda s: -s["time"]["updated"])
            return {"data": [] if "cursor" in query else newest, "cursor": {}}
        key, what = parts[0], parts[1:]
        if key not in self.sessions:
            return None
        if not what:
            return {"data": self.sessions[key]}
        if what == ["permission"]:
            return {"data": [self.asked[key]] if key in self.asked else []}
        if what[0] == "permission":
            self.asked.pop(key, None)
            return {}
        if what == ["message"]:
            start = int(query.get("cursor", ["0"])[0])
            page = self.messages[key][start:start + 50]
            return {"data": page, "cursor": {"next": str(start + len(page))}}
        if what[0] == "message":
            return {"data": next(m for m in self.messages[key] if m["id"] == what[1])}
        if what == ["prompt"]:
            self.say(key, ("user", body["text"]), state="running")
            return {}
        return {"data": []}


class Codex:
    """Answers the requests that dogwatch makes to the daemon of Codex, and writes its files."""

    def __init__(self, home):
        self.home, self.threads, self.asked, self.next = home / ".codex", {}, {}, None
        folder = self.home / "app-server-control"
        folder.mkdir(parents=True)
        (self.home / "sessions").mkdir()
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(str(folder / "app-server-control.sock"))
        listener.listen()
        threading.Thread(target=self.accept, args=(listener,), daemon=True).start()

    def add(self, name, cwd, ago, *messages, state="active"):
        """`state` is active, or idle once it is done."""
        at = int(time.time() - ago)
        key = f"01a2d391-0000-7000-8000-{len(self.threads):012}"
        self.threads[key] = {"id": key, "name": name, "cwd": str(cwd), "createdAt": at, "updatedAt": at,
                             "parentThreadId": None, "ephemeral": False, "status": {"type": state, "activeFlags": []}}
        self.write(key, "session_meta", {"cwd": str(cwd), "source": "cli", "git": {"branch": "main"}})
        self.write(key, "turn_context", {"cwd": str(cwd), "model": "gpt-5.5-codex", "effort": "high",
                                         "collaboration_mode": {"mode": "default"}})
        self.write(key, "event_msg", {"type": "thread_name_updated", "thread_name": name})
        self.say(key, *messages)
        return key

    def write(self, key, kind, payload):
        stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(self.threads[key]["updatedAt"]))
        with open(self.home / "sessions" / f"rollout-{key}.jsonl", "a") as file:
            file.write(json.dumps({"timestamp": stamp, "type": kind, "payload": payload}) + "\n")

    def say(self, key, *messages, state=None):
        for kind, text in messages:
            if kind in ("user", "assistant"):
                part = {"type": "input_text" if kind == "user" else "output_text", "text": text}
                item = {"type": "message", "role": kind, "content": [part]}
            else:
                item = {"type": "function_call", "name": "exec_command", "arguments": json.dumps({"cmd": text})}
            self.write(key, "response_item", item)
        if state:
            self.threads[key]["status"] = {"type": state, "activeFlags": []}

    def ask(self, key, question, options):
        """The agent asks a question with choices."""
        self.threads[key]["status"]["activeFlags"] = ["waitingOnUserInput"]
        self.asked[key] = {"id": 1, "method": "item/tool/requestUserInput", "params": {
            "threadId": key, "turnId": "turn", "itemId": "item", "questions": [
                {"id": "q0", "question": question, "isOther": True, "isSecret": False,
                 "options": [{"label": label, "description": text} for label, text in options]}]}}

    def answer(self, method, params):
        key = params.get("threadId")
        if method == "thread/list":
            return {"data": list(self.threads.values())}
        if method == "thread/start":
            key = self.add(self.next, params["cwd"], 0)
            return {"thread": self.threads[key]}
        if method == "turn/start":
            self.say(key, ("user", params["input"][0]["text"]), state="active")
        if method == "thread/resume":
            return {"cwd": self.threads[key]["cwd"], "model": "gpt-5.5-codex"}
        if method == "thread/turns/list":
            return {"data": [{"id": "turn", "status": "completed"}]}
        if method == "skills/list":
            return {"data": [{"skills": []}]}
        return {}

    def accept(self, listener):
        while True:
            client, _ = listener.accept()
            threading.Thread(target=self.serve, args=(client,), daemon=True).start()

    def serve(self, client):
        """A WebSocket with only what this needs: short messages of text, each in one piece."""
        file = client.makefile("rwb")

        def send(message):
            data = json.dumps(message).encode()
            size = bytes([len(data)]) if len(data) < 126 else b"\x7e" + struct.pack(">H", len(data))
            file.write(b"\x81" + size + data)
            file.flush()

        try:
            while (line := file.readline().strip()):
                if line.lower().startswith(b"sec-websocket-key:"):
                    key = line.split(b":", 1)[1].strip()
            accept = base64.b64encode(hashlib.sha1(key + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest())
            file.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                       b"Sec-WebSocket-Accept: " + accept + b"\r\n\r\n")
            file.flush()
            while (head := file.read(2)):
                size = head[1] & 127
                if size == 126:
                    size = struct.unpack(">H", file.read(2))[0]
                mask = file.read(4)
                data = bytes(b ^ mask[i % 4] for i, b in enumerate(file.read(size)))
                if head[0] & 15 != 1:
                    continue
                said = json.loads(data)
                if "method" not in said:
                    for key in [k for k, asked in self.asked.items() if asked["id"] == said["id"]]:
                        del self.asked[key]
                        self.threads[key]["status"]["activeFlags"] = []
                    send({"method": "serverRequest/resolved", "params": {"requestId": said["id"]}})
                elif "id" in said:
                    send({"id": said["id"], "result": self.answer(said["method"], said.get("params") or {})})
                    asked = self.asked.get((said.get("params") or {}).get("threadId"))
                    if said["method"] == "thread/resume" and asked:
                        send(asked)
        except (OSError, struct.error, IndexError):
            pass  # dogwatch left
        finally:
            client.close()
