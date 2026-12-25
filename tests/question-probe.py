#!/usr/bin/env python3
"""Answer questions from the real Claude Code and the real Codex through the console.

Run after `cargo build --bin rc-troll`, with both clients installed:

    python3 tests/question-probe.py target/debug/rc-troll [CASE ...]

Each case has a temporary home, a private tmux server, its own console server and a
stand-in model on loopback. The model asks one scripted question, so the probe needs no
account and sends nothing out. The clients get no credentials from this machine. The
last check reads what the client sent back to the model.
"""

import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ASK = {"claude": "AskUserQuestion", "codex": "request_user_input"}
USAGE = {"input_tokens": 1, "output_tokens": 1}


def question(text, header, labels, many=False):
    options = [{"label": label, "description": f"About {label}"} for label in labels]
    return {
        "id": header.lower(),
        "question": text,
        "header": header,
        "multiSelect": many,
        "options": options,
    }


DATABASE = question(
    "Which `database` should I use?", "Database", ["Postgres", "SQLite"]
)
SERVICES = question(
    "Which services should it show?", "Services", ["Sign in", "Search", "Upload"], True
)
UPDATES = question("How often should it update?", "Updates", ["Every minute", "Hourly"])


class Model(BaseHTTPRequestHandler):
    """Asks the scripted question, then says Done. Keeps every tool result."""

    def log_message(self, *_):
        pass

    def do_GET(self):
        self.reply("{}")

    def do_HEAD(self):
        self.reply("")

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])) or b"{}")
        if "messages" in body:
            self.claude(body)
        elif "input" in body:
            self.codex(body)
        else:
            self.reply("{}")

    def reply(self, body, kind="application/json"):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.end_headers()
        self.wfile.write(body.encode())

    def events(self, *events):
        lines = [f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events]
        self.reply("".join(lines), "text/event-stream")

    def claude(self, body):
        blocks = [
            block
            for message in body["messages"]
            if isinstance(message["content"], list)
            for block in message["content"]
        ]
        results = [b["content"] for b in blocks if b.get("type") == "tool_result"]
        self.server.results.extend(json.dumps(r) for r in results)
        tools = [tool.get("name") for tool in body.get("tools") or []]
        asks = ASK["claude"] in tools and not results
        block = {"type": "text", "text": ""}
        delta = {"type": "text_delta", "text": "Done."}
        if asks:
            block = {
                "type": "tool_use",
                "id": "ask-1",
                "name": ASK["claude"],
                "input": {},
            }
            script = json.dumps({"questions": self.server.questions})
            delta = {"type": "input_json_delta", "partial_json": script}
        stop = {
            "stop_reason": "tool_use" if asks else "end_turn",
            "stop_sequence": None,
        }
        message = {
            "id": "message",
            "type": "message",
            "role": "assistant",
            "model": body.get("model"),
            "content": [],
            "stop_reason": None,
            "stop_sequence": None,
            "usage": USAGE,
        }
        if not body.get("stream"):
            text = [{"type": "text", "text": "{}"}]
            self.reply(json.dumps({**message, "content": text, **stop}))
            return
        self.events(
            {"type": "message_start", "message": message},
            {"type": "content_block_start", "index": 0, "content_block": block},
            {"type": "content_block_delta", "index": 0, "delta": delta},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": stop, "usage": USAGE},
            {"type": "message_stop"},
        )

    def codex(self, body):
        items = [item for item in body["input"] if isinstance(item, dict)]
        said = [at for at, item in enumerate(items) if item.get("role") == "user"]
        turn = items[said[-1] :] if said else items
        results = [i["output"] for i in turn if i.get("type") == "function_call_output"]
        self.server.results.extend(results)
        # Codex takes questions only in Plan mode, so the first turn asks nothing.
        planning = "Plan it" in json.dumps(turn[:1])
        item = {
            "type": "message",
            "id": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": "Done.", "annotations": []}],
        }
        if planning and not results:
            item = {
                "type": "function_call",
                "id": "call",
                "call_id": "ask-1",
                "name": ASK["codex"],
                "namespace": "message_user",
                "arguments": json.dumps({"questions": self.server.questions}),
                "status": "completed",
            }
        response = {
            "id": "response",
            "object": "response",
            "status": "completed",
            "output": [item],
            "usage": {**USAGE, "total_tokens": 2},
        }
        started = {**response, "status": "in_progress", "output": []}
        self.events(
            {"type": "response.created", "response": started},
            {"type": "response.output_item.added", "output_index": 0, "item": item},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": response},
        )


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def until(what, ready, seconds=25, every=0.2):
    end = time.time() + seconds
    while time.time() < end:
        value = ready()
        if value:
            return value
        time.sleep(every)
    raise AssertionError(f"timed out: {what}")


class Console:
    """One real client that waits on a question, and one console server."""

    def __init__(self, binary, agent, questions):
        self.agent = agent
        self.root = Path(tempfile.mkdtemp(prefix="rct-ask-", dir="/tmp")).resolve()
        self.home = self.root / "home"
        self.work = self.root / "work"
        self.log = self.home / ".local/state/rc-troll/hosts"
        for folder in (
            self.home / ".claude",
            self.home / ".codex",
            self.work,
            self.log,
        ):
            folder.mkdir(parents=True)
        self.model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
        self.model.questions, self.model.results = questions, []
        threading.Thread(target=self.model.serve_forever, daemon=True).start()
        self.server = None
        # Only what a client needs to run. No key or token of this machine goes along.
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.home),
            "TERM": "xterm-256color",
            "LANG": "en_US.UTF-8",
            "SHELL": "/bin/sh",
            "TMUX_TMPDIR": str(self.root),
        }
        self.configure_clients()
        self.start_client()
        self.start_server(binary)

    def configure_clients(self):
        url = f"http://127.0.0.1:{self.model.server_port}"
        self.client_env = {
            "ANTHROPIC_BASE_URL": url,
            "ANTHROPIC_AUTH_TOKEN": "stand-in",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            "DISABLE_AUTOUPDATER": "1",
        }
        project = {
            "hasTrustDialogAccepted": True,
            "hasCompletedProjectOnboarding": True,
        }
        settings = {
            "hasCompletedOnboarding": True,
            "projects": {str(self.work): project},
        }
        (self.home / ".claude.json").write_text(json.dumps(settings))
        (self.home / ".codex/config.toml").write_text(
            'model = "gpt-5"\nmodel_provider = "stand-in"\n'
            "check_for_update_on_startup = false\n"
            f'[model_providers.stand-in]\nname = "stand-in"\nbase_url = "{url}/v1"\n'
            'wire_api = "responses"\n'
            f'[projects."{self.work}"]\ntrust_level = "trusted"\n'
        )

    def tmux(self, *args):
        command = ["tmux", "-f", "/dev/null", *args]
        result = subprocess.run(command, env=self.env, text=True, capture_output=True)
        assert result.returncode == 0, result.stderr
        return result.stdout

    def screen(self):
        return self.tmux("capture-pane", "-p")

    def dialog(self):
        """The screen without the top, where Claude's logo moves."""
        return self.screen().strip().splitlines()[-12:]

    def keys(self, *keys):
        for key in keys:
            self.tmux("send-keys", key)
            time.sleep(0.3)

    def start_client(self):
        variables = [f"{key}={value}" for key, value in self.client_env.items()]
        # The probe's own PATH may put an old copy first, so a caller can name the client.
        client = os.environ.get(f"RC_TROLL_{self.agent.upper()}", self.agent)
        command = ["env", *variables, client, "Ask me"]
        size = ("-x", "100", "-y", "40", "-c", str(self.work))
        self.tmux("new-session", "-d", *size, *command)
        if self.agent == "codex":
            until("the first Codex turn", lambda: "Done." in self.screen())
            time.sleep(0.5)
            self.keys("BTab")
            until("Plan mode", lambda: "Plan mode (" in self.screen())
            self.tmux("send-keys", "-l", "Plan it")
            time.sleep(0.4)
            self.keys("Enter")
        first = self.model.questions[0]["options"][0]["label"]
        until(
            "the question", lambda: f"1. {first}" in self.screen().replace("[ ] ", "")
        )

    def transcript(self):
        folder = ".claude/projects" if self.agent == "claude" else ".codex/sessions"
        for path in (self.home / folder).rglob("*.jsonl"):
            if '"ask-1"' in path.read_text():
                return path
        return None

    def start_server(self, binary):
        path = until("the question in the transcript", self.transcript)
        first = json.loads(path.read_text().splitlines()[0])
        self.session = path.stem if self.agent == "claude" else first["payload"]["id"]
        self.pane, pid = self.tmux(
            "display-message", "-p", "#{pane_id} #{pane_pid}"
        ).split()
        now = int(time.time())
        event = {
            "v": 1,
            "session": self.session,
            "agent": self.agent,
            "agent_pid": int(pid),
            "title": "Probe",
            "cwd": str(self.work),
            "tmux": self.pane,
            "transcript_path": str(path),
            "agent_home": str(self.home / f".{self.agent}"),
        }
        tool = {"event": "PreToolUse", "tool": ASK[self.agent], "ts": now}
        started = {"event": "SessionStart", "ts": now - 2}
        records = [started, tool]
        if self.agent == "claude":
            # Claude asks for permission to show its own question.
            records.append({**tool, "event": "PermissionRequest"})
        lines = [json.dumps({**event, **extra}) + "\n" for extra in records]
        host = os.uname().nodename.removesuffix(".local")
        (self.log / f"{host}-2099-01-01.jsonl").write_text("".join(lines))
        self.port = free_port()
        config = self.root / "config.toml"
        config.write_text(
            f"version=1\n[server]\nport={self.port}\n[usage]\nproviders=[]\n"
        )
        command = [binary, "serve", "--no-connect", "--config", str(config)]
        output = (self.root / "server.log").open("w")
        self.server = subprocess.Popen(
            command, env=self.env, stdout=output, stderr=output
        )
        token = self.home / ".local/state/rc-troll/owner.token"
        until("the owner token", lambda: token.exists() and token.read_text().strip())
        self.token = token.read_text().strip()
        until("the server", self.selected)

    def call(self, path, body=None):
        request = urllib.request.Request(
            f"http://127.0.0.1:{self.port}{path}",
            None if body is None else json.dumps(body).encode(),
            {
                "Authorization": f"Bearer {self.token}",
                "Content-Type": "application/json",
                "Origin": f"http://127.0.0.1:{self.port}",
            },
        )
        try:
            with urllib.request.urlopen(request, timeout=40) as reply:
                return reply.status, json.load(reply)
        except urllib.error.HTTPError as error:
            return error.code, json.loads(error.read() or b"{}")

    def selected(self):
        try:
            _, data = self.call(f"/api/state?session={self.session}&host=Local")
        except urllib.error.URLError:
            return None
        return data.get("selected")

    def answer(self, *answers, request="request-1", question="ask-1", pane=None):
        body = {
            "requestId": request,
            "questionId": question,
            "expectedHost": "Local",
            "expectedPaneId": pane or self.pane,
            "answers": [{"picked": p, "other": o} for p, o in answers],
        }
        return self.call(f"/api/sessions/{self.session}/answer", body)

    def sent(self, *answers):
        reply = self.answer(*answers)
        assert reply == (200, {"ok": True}), reply

    def received(self, *words):
        until("the agent's answer", lambda: self.model.results, 5)
        text = self.model.results[0]
        assert all(word in text for word in words), f"{words} not in {text}"
        assert self.selected()["question"] is None, (
            "the console still shows the question"
        )

    def refused(self, reply, status, code):
        assert (reply[0], reply[1].get("code")) == (status, code), reply

    def close(self):
        if self.server:
            self.server.terminate()
            self.server.wait(10)
        subprocess.run(["tmux", "kill-server"], env=self.env, capture_output=True)
        self.model.shutdown()
        self.model.server_close()
        # Codex leaves a helper behind that outlives its terminal. It writes its files again
        # after they are deleted, so it has to end first. The path names this home only.
        helpers = f"^{re.escape(str(self.root))}/home/"
        subprocess.run(["pkill", "-9", "-f", helpers], capture_output=True)
        shutil.rmtree(self.root, ignore_errors=True)


def picks_one(console):
    shown = until("the question in the console", lambda: console.selected()["question"])
    now = console.selected()
    assert now["needsInput"] is True, {**now, "messages": []}
    assert shown["questions"][0]["text"] == DATABASE["question"], shown
    console.sent(([1], ""))
    console.received("SQLite")


def types_one(console):
    console.sent(([], "Use 2 DuckDB files, 台灣"))
    console.received("Use 2 DuckDB files")


def answers_a_set(console):
    first = ([0, 2], "Billing, 2 of them") if console.agent == "claude" else ([1], "")
    console.sent(first, ([], "Never"))
    console.received(
        *(["Sign in, Upload", "Billing"] if first[1] else ["SQLite"]), "Never"
    )


def answers_a_plain_set(console):
    console.sent(([1], ""), ([1], ""))
    console.received("Search" if console.agent == "claude" else "SQLite", "Hourly")


def picks_many(console):
    # Someone at the terminal ticked the wrong service first.
    console.keys("2")
    console.sent(([0, 2], ""))
    console.received("Sign in, Upload")
    assert "Search" not in console.model.results[0]


def refuses_and_repeats(console):
    before = console.dialog()
    console.refused(
        console.answer(([1], ""), question="ask-0"), 409, "question_changed"
    )
    console.refused(console.answer(([1], ""), pane="%9", request="b"), 409, "stale")
    for number, bad in enumerate([([2], ""), ([0, 1], ""), ([0], "Both"), ([], "")]):
        console.refused(console.answer(bad, request=f"bad-{number}"), 400, "answers")
    console.refused(console.answer(([], "a\nb"), request="c"), 400, "answers")
    assert console.dialog() == before, "a refused answer reached the terminal"
    # A double press: one answer goes out, and the other learns that it runs or ran.
    with ThreadPoolExecutor() as pool:
        same = {"request": "double"}
        replies = list(pool.map(lambda _: console.answer(([1], ""), **same), range(2)))
    assert (200, {"ok": True}) in replies, replies
    assert all(r[0] == 200 or r[1]["code"] == "in_progress" for r in replies), replies
    assert console.answer(([0], ""), request="double") == (200, {"ok": True})
    console.received("SQLite")
    time.sleep(1)
    assert "Postgres" not in "".join(console.model.results)
    console.refused(console.answer(([1], ""), request="late"), 409, "question_changed")


def leaves_a_moved_question(console):
    console.keys("2")
    before = console.dialog()
    console.refused(console.answer(([1], ""), ([1], "")), 409, "question_moved")
    assert console.dialog() == before, "a refused answer reached the terminal"
    assert not console.model.results


def survives_a_lost_connection(console):
    body = {
        "requestId": "lost",
        "questionId": "ask-1",
        "expectedHost": "Local",
        "expectedPaneId": console.pane,
        "answers": [{"picked": [0, 1], "other": "More"}, {"picked": [1], "other": ""}],
    }
    data = json.dumps(body).encode()
    with socket.create_connection(("127.0.0.1", console.port)) as sock:
        head = (
            f"POST /api/sessions/{console.session}/answer HTTP/1.1\r\n"
            f"Host: 127.0.0.1:{console.port}\r\n"
            f"Origin: http://127.0.0.1:{console.port}\r\nAuthorization: Bearer {console.token}\r\n"
            f"Content-Type: application/json\r\nContent-Length: {len(data)}\r\n\r\n"
        )
        sock.sendall(head.encode() + data)
        until("the first key", lambda: "[✔]" in console.screen(), 5, 0.01)
    time.sleep(1)
    before = console.dialog()
    # The same press again must report the doubt, not answer a second time.
    again = console.answer(([0, 1], "More"), ([1], ""), request="lost")
    if again[0] != 200:
        console.refused(again, 502, "unconfirmed")
        assert console.dialog() == before, "a repeat pressed more keys"


CASES = {
    "claude-one": ("claude", [DATABASE], picks_one),
    "claude-typed": ("claude", [DATABASE], types_one),
    "claude-many": ("claude", [SERVICES], picks_many),
    "claude-set": ("claude", [SERVICES, UPDATES], answers_a_set),
    "claude-plain-set": ("claude", [SERVICES, UPDATES], answers_a_plain_set),
    "claude-refuses": ("claude", [DATABASE], refuses_and_repeats),
    "claude-moved": ("claude", [DATABASE, UPDATES], leaves_a_moved_question),
    "claude-lost": ("claude", [SERVICES, UPDATES], survives_a_lost_connection),
    "codex-one": ("codex", [DATABASE], picks_one),
    "codex-typed": ("codex", [DATABASE], types_one),
    "codex-set": ("codex", [DATABASE, UPDATES], answers_a_set),
    "codex-plain-set": ("codex", [DATABASE, UPDATES], answers_a_plain_set),
    "codex-refuses": ("codex", [DATABASE], refuses_and_repeats),
    "codex-moved": ("codex", [DATABASE, UPDATES], leaves_a_moved_question),
}


def run(binary, name):
    agent, questions, check = CASES[name]
    console = None
    try:
        console = Console(binary, agent, questions)
        check(console)
        return name, ""
    except Exception as error:  # noqa: BLE001 - each case reports its own failure
        screen = console.screen() if console else ""
        line = traceback.extract_tb(error.__traceback__)[-1].line
        return name, f"{type(error).__name__}: {error}\nat: {line}\n{screen.strip()}"
    finally:
        if console:
            console.close()


def main():
    binary = str(Path(sys.argv[1]).resolve())
    names = sys.argv[2:] or list(CASES)
    # Real clients are heavy, and the waits below measure real time.
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = list(pool.map(lambda name: run(binary, name), names))
    for name, failure in results:
        print(
            f"{'FAIL' if failure else 'ok'}  {name}{': ' + failure if failure else ''}"
        )
    return any(failure for _, failure in results)


if __name__ == "__main__":
    sys.exit(main())
