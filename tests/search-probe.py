#!/usr/bin/env python3
"""Search in a conversation, and jump to a message far before the loaded ones.

Run after `cargo build --bin rc-troll`:

    python3 tests/search-probe.py target/debug/rc-troll

Made-up sessions run in a private tmux server with a temporary home. It never starts
a real agent.
"""

import importlib.util
import os
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "console_probe", HERE / "console-probe.py"
)
console = importlib.util.module_from_spec(spec)
spec.loader.exec_module(console)
shared = console.shared

MESSAGES = 3000
# The number of the message with the decision, far before the newest 800.
DECISION = 400
# The summaries of a compaction, one far back and one in the newest messages.
COMPACTED = (300, 2950)
# In the session that grows, near enough to close the gap with a few presses.
NEAR = 2100
PASSED = "Search checks passed."


def said(number):
    if number in COMPACTED:
        return (
            f"Summary {number}: the migration plan is final. <teammate-message> stays."
        )
    if number == DECISION:
        return "We keep the OLD table name. 我們決定保留舊的資料表。 <img src=x onerror=alert(1)>"
    return f"Message number {number}."


def transcript(name):
    if name == "other":
        text = {"type": "text", "text": "Another session."}
        return console.json.dumps(console.message("user", text)) + "\n"
    records = []
    for number in range(1, MESSAGES + 1):
        role = "user" if number % 2 else "assistant"
        text = {"type": "text", "text": said(number)}
        record = console.message(role, text)
        if number in COMPACTED:
            record = dict(console.message("user", text), isCompactSummary=True)
        records.append(console.json.dumps(record) + "\n")
    return "".join(records)


def grow(path, stop):
    """A tool that runs and then fails, and a reply, again and again below the gap."""
    for number in range(1000):
        call = console.tool("Bash", f"live-{number}", {"command": "make"})
        result = {
            "type": "tool_result",
            "tool_use_id": f"live-{number}",
            "content": "no",
            "is_error": True,
        }
        reply = {"type": "text", "text": f"Live {number}"}
        for role, content in (
            ("assistant", call),
            ("user", result),
            ("assistant", reply),
        ):
            if stop.wait(0.8):
                return
            with path.open("a") as stream:
                stream.write(console.json.dumps(console.message(role, content)) + "\n")


def drive(root, origin, token):
    session = f"rct-search-{os.getpid()}"
    script = root / "search.js"
    source = (HERE / "search-browser.js").read_text()
    for name, value in (
        ("ORIGIN", origin),
        ("TOKEN", token),
        ("DECISION", str(DECISION)),
        ("NEAR", str(NEAR)),
    ):
        source = source.replace(name, value)
    script.write_text(source)
    try:
        shared.browser(root, session, "open")
        result = shared.browser(root, session, "run-code", f"--filename={script}")
        assert PASSED in result, result
        print(PASSED)
    finally:
        subprocess.run(
            ["playwright-cli", f"-s:{session}", "close"], cwd=root, capture_output=True
        )


def check(binary, root):
    home = root / "home"
    events = home / ".local/state/rc-troll/hosts"
    events.mkdir(parents=True)
    env = dict(os.environ, HOME=str(home), TMUX_TMPDIR=str(root))
    for key in shared.ENV_KEYS:
        env.pop(key, None)

    def tmux(*args):
        command = ["tmux", "-f", "/dev/null", *args]
        return subprocess.check_output(command, env=env, text=True).strip()

    console.SESSIONS = {name: {"event": "Stop"} for name in ("long", "other", "grows")}
    console.transcript = transcript
    port = shared.free_port()
    config = root / "config.toml"
    config.write_text(f"version=1\n[server]\nport={port}\n[usage]\nproviders=[]\n")
    server = None
    stop = threading.Event()
    try:
        host = os.uname().nodename.removesuffix(".local")
        console.start(tmux, home, events / f"{host}-2099-01-01.jsonl")
        server = subprocess.Popen(
            [binary, "serve", "--no-connect", "--config", str(config)],
            env=env,
            stdout=subprocess.DEVNULL,
        )
        token = shared.wait_for_token(home)
        shared.wait_for_listener(port)
        path = home / ".claude/projects/work/grows.jsonl"
        threading.Thread(target=grow, args=(path, stop), daemon=True).start()
        drive(root, f"http://127.0.0.1:{port}", token)
    finally:
        stop.set()
        if server:
            server.terminate()
            server.wait(timeout=10)
        subprocess.run(["tmux", "kill-server"], env=env, capture_output=True)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory(prefix="rct-search-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory))
