"""Stand-ins for the models behind the real Claude Code and the real Codex.

A probe gives each client its own small server on loopback and a `brain`: a function that
gets the last turn of the conversation and returns the next step. So a probe needs no
account, sends nothing out, and decides what each agent says and which command it runs.
"""

import json
import re
import threading
import uuid
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

USAGE = {"input_tokens": 1, "output_tokens": 1}
# Both clients put their own notes into the role of the user. These start none of our turns.
NOTES = ("<system-reminder>", "<environment_context>")


@dataclass(frozen=True)
class Shell:
    """The model runs a command with the shell tool of its client."""

    command: str
    background: bool = False


@dataclass(frozen=True)
class Asks:
    """The model asks its user. Only Claude Code takes a question in each mode."""

    questions: list


@dataclass
class Turn:
    """The words that started the last turn, and each tool result since then."""

    said: str = ""
    results: list = field(default_factory=list)
    # The client woke the model, because background work ended.
    woken: bool = False


def words(content):
    """The text of a message or a tool result. Both clients also use a list of blocks."""
    if isinstance(content, str):
        return content
    parts = [part.get("text", "") for part in content or [] if isinstance(part, dict)]
    return "\n".join(parts)


def claude_turn(body):
    turn = Turn()
    for message in body["messages"]:
        content = message["content"]
        blocks = (
            content
            if isinstance(content, list)
            else [{"type": "text", "text": content}]
        )
        for block in blocks if message["role"] == "user" else []:
            turn = after_block(turn, block)
    return turn


def after_block(turn, block):
    if block.get("type") == "tool_result":
        turn.results.append(words(block.get("content")))
        return turn
    text = block.get("text", "")
    if "<task-notification>" in text:
        return Turn(turn.said, turn.results, woken=True)
    if not text.strip() or text.startswith(NOTES):
        return turn
    return Turn(text)


def codex_turn(body):
    turn = Turn()
    for item in body["input"]:
        kind = str(item.get("type", ""))
        if kind.endswith("call_output"):
            turn.results.append(words(item.get("output")))
        if item.get("role") != "user":
            continue
        text = words(item.get("content"))
        turn = turn if text.startswith(NOTES) else Turn(text)
    return turn


class Model(BaseHTTPRequestHandler):
    """Speaks the streaming form of both model APIs."""

    def log_message(self, *_):
        pass

    def do_GET(self):
        self.reply("{}")

    def do_HEAD(self):
        self.reply("")

    def do_POST(self):
        size = int(self.headers.get("content-length") or 0)
        body = json.loads(self.rfile.read(size) or b"{}")
        if "messages" in body and "count_tokens" not in self.path:
            self.claude(body)
        elif "input" in body:
            self.codex(body)
        else:
            self.reply('{"input_tokens": 1}')

    def reply(self, body, kind="application/json"):
        try:
            self.send_response(200)
            self.send_header("content-type", kind)
            self.end_headers()
            self.wfile.write(body.encode())
        except (BrokenPipeError, ConnectionResetError):
            # Escape in the client closes the connection. The probe checks what follows.
            self.server.closed += 1

    def events(self, *events):
        lines = [f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events]
        self.reply("".join(lines), "text/event-stream")

    def step(self, turn):
        self.server.turns.append(turn)
        return self.server.brain(turn)

    def claude(self, body):
        tools = [tool.get("name") for tool in body.get("tools") or []]
        message = {
            "id": f"msg_{uuid.uuid4().hex}",
            "type": "message",
            "role": "assistant",
            "model": body.get("model"),
            "content": [],
            "stop_reason": None,
            "stop_sequence": None,
            "usage": self.server.usage,
        }
        if "Bash" not in tools or not body.get("stream"):
            # A side job of the client, such as a title. It is no turn of the conversation.
            text = [{"type": "text", "text": "{}"}]
            end = {"content": text, "stop_reason": "end_turn"}
            self.claude_events(message, "{}") if body.get("stream") else self.reply(
                json.dumps({**message, **end})
            )
            return
        self.claude_events(message, self.step(claude_turn(body)))

    def claude_events(self, message, step):
        block = {"type": "text", "text": ""}
        delta = {"type": "text_delta", "text": step}
        if not isinstance(step, str):
            name, given = claude_tool(step)
            tool = f"toolu_{uuid.uuid4().hex}"
            block = {"type": "tool_use", "id": tool, "name": name, "input": {}}
            delta = {"type": "input_json_delta", "partial_json": json.dumps(given)}
        reason = "end_turn" if isinstance(step, str) else "tool_use"
        stop = {"stop_reason": reason, "stop_sequence": None}
        self.events(
            {"type": "message_start", "message": message},
            {"type": "content_block_start", "index": 0, "content_block": block},
            {"type": "content_block_delta", "index": 0, "delta": delta},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": stop, "usage": self.server.usage},
            {"type": "message_stop"},
        )

    def codex(self, body):
        if not body.get("tools"):
            # Codex asks for a title with the same words. It is no turn of the conversation.
            self.codex_events(codex_words("Made-up title"))
            return
        turn = codex_turn(body)
        # A command that runs for long returns early. An agent then looks at it again.
        running = (
            re.search(r"session ID (\d+)", turn.results[-1]) if turn.results else None
        )
        if running:
            given = {"session_id": int(running[1]), "chars": "", "yield_time_ms": 9000}
            self.codex_events(codex_call("write_stdin", given))
            return
        step = self.step(turn)
        if isinstance(step, str):
            self.codex_events(codex_words(step))
            return
        given = {"cmd": step.command, "yield_time_ms": 9000}
        self.codex_events(codex_call("exec_command", given))

    def codex_events(self, item):
        response = {
            "id": f"response-{uuid.uuid4()}",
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


def claude_tool(step):
    if isinstance(step, Asks):
        return "AskUserQuestion", {"questions": step.questions}
    given = {"command": step.command, "description": "Probe step", "timeout": 600000}
    return "Bash", {**given, **({"run_in_background": True} if step.background else {})}


def codex_words(text):
    return {
        "type": "message",
        "id": f"message-{uuid.uuid4()}",
        "role": "assistant",
        "status": "completed",
        "content": [{"type": "output_text", "text": text, "annotations": []}],
    }


def codex_call(name, given):
    return {
        "type": "function_call",
        "id": f"call-{uuid.uuid4()}",
        "call_id": f"call-{uuid.uuid4()}",
        "name": name,
        "arguments": json.dumps(given),
        "status": "completed",
    }


def serve(brain):
    """One model on a free port of loopback. `turns` holds each turn that it was asked, and
    `usage` is what it says about the length of the conversation."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.daemon_threads = True
    server.brain, server.turns, server.closed = brain, [], 0
    server.usage = USAGE
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server
