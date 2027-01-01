#!/usr/bin/env python3
"""The divider of a compacted conversation in the web console, on an isolated server and tmux.

Run after `cargo build --bin rc-troll`:

    python3 tests/compaction-probe.py target/debug/rc-troll

One fixture session runs in a private tmux server with a temporary home. The probe writes
its transcript, and playwright-cli reads the chat. It never starts a real agent.
"""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location(
    "status_clear_probe", HERE / "status-clear-probe.py"
)
SHARED = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SHARED)


def row(role, content, **more):
    message = {"role": role, "content": content}
    stamp = "2026-01-01T00:00:00Z"
    return dict({"type": role, "timestamp": stamp, "message": message}, **more)


def compacted(number, reply):
    """A tool, a summary that the client writes inside the turn, and the rest of the reply."""
    call = {"type": "tool_use", "id": f"call{number}", "name": "Bash"}
    call["input"] = {"command": "true"}
    result = {"type": "tool_result", "tool_use_id": f"call{number}", "content": "ok"}
    return [
        row("assistant", [call]),
        row("user", [result]),
        row("user", f"Made-up summary {number}", isCompactSummary=True),
        row("assistant", [{"type": "text", "text": reply}]),
    ]


def write(path, records):
    with path.open("a") as stream:
        stream.write("".join(json.dumps(record) + "\n" for record in records))


def drive(root, origin, token, steps):
    template = (HERE / "compaction-browser.js").read_text()
    session = f"rct-compact-{os.getpid()}"
    try:
        SHARED.browser(root, session, "open")
        for step, records, path in steps:
            write(path, records)
            script = root / f"{step}.js"
            filled = template.replace("ORIGIN", origin).replace("TOKEN", token)
            script.write_text(filled.replace("STEP", step))
            result = SHARED.browser(root, session, "run-code", f"--filename={script}")
            passed = f"Compaction step {step} passed."
            assert passed in result, result
            print(passed)
    finally:
        subprocess.run(
            ["playwright-cli", f"-s:{session}", "close"], cwd=root, capture_output=True
        )


def check(binary, root):
    home = root / "home"
    path = home / ".claude/projects/test/packed.jsonl"
    path.parent.mkdir(parents=True)
    env = dict(os.environ, HOME=str(home), TMUX_TMPDIR=str(root))
    for key in (*SHARED.ENV_KEYS, "AGENT_HOOK_AGENT_PID"):
        env.pop(key, None)

    def tmux(*args):
        return subprocess.check_output(
            ["tmux", "-f", "/dev/null", *args], env=env, text=True
        ).strip()

    begin = [row("user", "Do the work"), *compacted(1, "After the first one.")]
    write(path, begin)
    port = SHARED.free_port()
    config = root / "config.toml"
    config.write_text(f"version=1\n[server]\nport={port}\n")
    server = None
    try:
        tmux("new-session", "-d", "sleep 300")
        SHARED.start_session(tmux, home, "packed")
        server = subprocess.Popen(
            [binary, "serve", "--no-connect", "--config", str(config)],
            env=env,
            stdout=subprocess.DEVNULL,
        )
        token = SHARED.wait_for_token(home)
        SHARED.wait_for_listener(port)
        steps = (
            ("loaded", [], path),
            ("appended", compacted(2, "After the second one."), path),
        )
        drive(root, f"http://127.0.0.1:{port}", token, steps)
    finally:
        if server:
            server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
        subprocess.run(["tmux", "kill-server"], env=env, capture_output=True)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory(prefix="rct-compact-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory))
