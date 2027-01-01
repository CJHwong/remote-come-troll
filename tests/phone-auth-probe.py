#!/usr/bin/env python3
"""Check the phone console's session renewal against the real server.

Run after `cargo build -p rc-troll`:

    python3 tests/phone-auth-probe.py target/debug/rc-troll

The probe seeds an enrolled device in an isolated trust.json, so no relay or pipe
is needed. The phone view signs in with that device token. A server restart drops
the in-memory session. The page must post auth-expired, keep its DOM, and resume
after window.rcTrollAuthenticate. A reload with no session must post
auth-missing and recover after renewal. A late 401 of the old session must not end a
new one. A restart without the device must end in
auth-failed with status 401. Everything runs in a temporary home.
"""

import hashlib
import json
import os
import secrets
import socket
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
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


def write_trust(state, token):
    devices = []
    if token:
        digest = hashlib.sha256(token.encode()).hexdigest()
        devices.append({"peer": "a" * 64, "token_hash": digest})
    path = state / "trust.json"
    path.write_text(json.dumps({"version": 1, "devices": devices, "revoked": []}))
    path.chmod(0o600)


def health(origin):
    with urlopen(origin + "/api/health", timeout=2) as response:
        return json.loads(response.read())


class Server:
    def __init__(self, binary, root, port):
        self.binary = binary
        self.root = root
        self.origin = f"http://127.0.0.1:{port}"
        self.config = root / "config.toml"
        self.config.write_text(f"version=1\n[server]\nport={port}\n")
        self.env = dict(os.environ, HOME=str(root / "home"), TMUX_TMPDIR=str(root))
        for key in ENV_KEYS:
            self.env.pop(key, None)
        self.process = None
        self.log = (root / "server.log").open("a")

    def start(self):
        self.process = subprocess.Popen(
            [self.binary, "serve", "--config", str(self.config)],
            env=self.env,
            stdout=self.log,
            stderr=subprocess.STDOUT,
        )
        for _ in range(100):
            try:
                answer = health(self.origin)
                if answer.get("pid") == self.process.pid:
                    return answer["pid"]
            except OSError:
                pass
            time.sleep(0.1)
        raise AssertionError("the isolated server did not answer")

    def stop(self):
        if self.process is None:
            return
        self.process.terminate()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.process = None


def browser(root, session, *args):
    result = subprocess.run(
        ["playwright-cli", f"-s:{session}", *args],
        cwd=root,
        text=True,
        capture_output=True,
        timeout=120,
    )
    if result.returncode or "### Error" in result.stdout:
        raise AssertionError(result.stdout + result.stderr)
    return result.stdout.split("### Ran")[0].strip()


def phase(root, session, origin, token, name):
    script = root / f"phone-auth-{name}.js"
    script.write_text(
        (HERE / "phone-auth-browser.js")
        .read_text()
        .replace("PHASE", json.dumps(name))
        .replace("TOKEN", json.dumps(token))
        .replace("ORIGIN", origin)
    )
    print(browser(root, session, "run-code", f"--filename={script}"))


def main(binary):
    root = Path(tempfile.mkdtemp(prefix="rct-phone-auth-"))
    state = root / "home/.local/state/rc-troll"
    state.mkdir(parents=True, mode=0o700)
    token = secrets.token_hex(32)
    write_trust(state, token)
    server = Server(binary, root, free_port())
    session = f"rct-phone-auth-{os.getpid()}"
    try:
        first = server.start()
        browser(root, session, "open", "about:blank")
        phase(root, session, server.origin, token, "open")

        server.stop()
        second = server.start()
        assert second != first, "the restarted server kept its pid"
        print(f"Server restarted: pid {first} became {second}.")
        phase(root, session, server.origin, token, "expired")

        # The page must wait for its answer before the server goes away, so the phase
        # runs beside the restart.
        with ThreadPoolExecutor() as pool:
            late = pool.submit(phase, root, session, server.origin, token, "late")
            time.sleep(2)
            server.stop()
            server.start()
            late.result()

        server.stop()
        server.start()
        print("Server restarted again before a reload with no token.")
        phase(root, session, server.origin, token, "missing")

        server.stop()
        write_trust(state, "")
        server.start()
        print("Server restarted without the device.")
        phase(root, session, server.origin, token, "revoked")
        print("Phone renewal checks passed.")
    finally:
        subprocess.run(
            ["playwright-cli", f"-s:{session}", "close"],
            cwd=root,
            capture_output=True,
            text=True,
        )
        server.stop()
        server.log.close()


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
