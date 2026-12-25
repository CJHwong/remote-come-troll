#!/usr/bin/env python3
"""Clear unread sessions in the web console against an isolated server and tmux.

Run after `cargo build --bin rc-troll`:

    python3 tests/status-clear-probe.py target/debug/rc-troll

Two fixture sessions run in a private tmux server with a temporary home. The probe
writes their replies to the event log, and playwright-cli clears them. It then reads
the saved checkpoint. It never starts a real agent.
"""

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SESSIONS = ("first", "second")
ENV_KEYS = (
    "TMUX",
    "TMUX_PANE",
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "RC_TROLL_DIR",
    "RC_TROLL_MEMORY",
)


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_for_token(home):
    path = home / ".local/state/rc-troll/owner.token"
    for _ in range(100):
        if path.exists() and path.read_text().strip():
            return path.read_text().strip()
        time.sleep(0.1)
    raise AssertionError("The isolated server did not issue an owner token.")


def wait_for_listener(port):
    for _ in range(100):
        try:
            socket.create_connection(("127.0.0.1", port), timeout=1).close()
            return
        except OSError:
            time.sleep(0.1)
    raise AssertionError("The isolated server did not listen.")


def browser(root, session, *args):
    result = subprocess.run(
        ["playwright-cli", f"-s:{session}", *args],
        cwd=root,
        text=True,
        capture_output=True,
        # Only a run that hangs may reach this. One part takes 40 seconds, or 90 on a busy machine.
        timeout=180,
    )
    if result.returncode or "### Error" in result.stdout:
        raise AssertionError(result.stdout + result.stderr)
    return result.stdout


def start_session(tmux, home, name):
    info = tmux("new-session", "-dP", "-F", "#{pane_id} #{pane_pid}", "sleep 300")
    pane, pid = info.split()
    directory = home / ".claude/sessions"
    directory.mkdir(parents=True, exist_ok=True)
    record = {"sessionId": name, "pid": int(pid), "cwd": str(home), "tmux": pane}
    (directory / f"{pid}.json").write_text(json.dumps(record))
    return int(pid)


def write_replies(log, pids):
    with log.open("a") as stream:
        for name, pid in pids.items():
            record = {
                "session": name,
                "agent": "claude",
                "agent_pid": pid,
                "event": "Stop",
                "ts": int(time.time()),
            }
            stream.write(json.dumps(record) + "\n")


def drive(root, origin, token, reply):
    template = (HERE / "status-clear-browser.js").read_text()
    session = f"rct-clear-{os.getpid()}"
    try:
        browser(root, session, "open")
        for step in ("load", "later", "phone", "notification"):
            if step != "load":
                reply()
                time.sleep(1)
            script = root / f"{step}.js"
            script.write_text(
                template.replace("ORIGIN", origin)
                .replace("TOKEN", token)
                .replace("STEP", step)
            )
            result = browser(root, session, "run-code", f"--filename={script}")
            passed = f"Status clear step {step} passed."
            assert passed in result, result
            print(passed)
    finally:
        subprocess.run(
            ["playwright-cli", f"-s:{session}", "close"],
            cwd=root,
            capture_output=True,
        )


def check(binary, root):
    home = root / "home"
    events = home / ".local/state/rc-troll/hosts"
    events.mkdir(parents=True)
    env = dict(os.environ, HOME=str(home), TMUX_TMPDIR=str(root))
    for key in ENV_KEYS:
        env.pop(key, None)

    def tmux(*args):
        return subprocess.check_output(
            ["tmux", "-f", "/dev/null", *args], env=env, text=True
        ).strip()

    port = free_port()
    config = root / "config.toml"
    config.write_text(f"version=1\n[server]\nport={port}\n")
    server = None
    try:
        pids = {name: start_session(tmux, home, name) for name in SESSIONS}
        host = os.uname().nodename.removesuffix(".local")
        log = events / f"{host}-2099-01-01.jsonl"
        write_replies(log, pids)
        server = subprocess.Popen(
            [binary, "serve", "--no-connect", "--config", str(config)],
            env=env,
            stdout=subprocess.DEVNULL,
        )
        token = wait_for_token(home)
        wait_for_listener(port)
        origin = f"http://127.0.0.1:{port}"
        drive(root, origin, token, lambda: write_replies(log, pids))
        saved = json.loads((home / ".local/state/rc-troll/state.json").read_text())
        positions = saved["memory"]["acknowledgedPositions"]
        assert set(positions) == {f"Local/{name}" for name in SESSIONS}, positions
        print("The checkpoint holds both clears.")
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
    with tempfile.TemporaryDirectory(prefix="rct-clear-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory))
