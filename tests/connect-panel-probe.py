#!/usr/bin/env python3
"""Check the Connect panel against an isolated server and a real pipe.

Run after `cargo build -p rc-troll -p rc-troll-pipe`:

    python3 tests/connect-panel-probe.py target/debug/rc-troll target/debug/rc-troll-pipe

The probe checks the HTTP contract first. Starting remote access and polling the
status must not issue a pairing code. Only POST /api/connect/pair does. Then
playwright-cli drives the panel. Everything runs in a temporary home.
"""

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.request import Request, urlopen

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


def owner_token(home):
    path = home / ".local/state/rc-troll/owner.token"
    for _ in range(200):
        try:
            token = path.read_text().strip()
        except FileNotFoundError:
            token = ""
        if len(token) == 64:
            return token
        time.sleep(0.05)
    raise AssertionError("The private server did not issue an owner token.")


def api(origin, token, method, path):
    headers = {"Authorization": f"Bearer {token}"}
    if method == "POST":
        # State changes must look like a same-origin browser request.
        headers["Origin"] = origin
        headers["Sec-Fetch-Site"] = "same-origin"
        headers["Content-Type"] = "application/json"
    request = Request(
        origin + path,
        method=method,
        headers=headers,
        data=b"{}" if method == "POST" else None,
    )
    with urlopen(request, timeout=10) as response:
        return json.loads(response.read())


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
    return result.stdout


def main(binary, pipe):
    root = Path(tempfile.mkdtemp(prefix="rct-connect-"))
    home = root / "home"
    home.mkdir()
    port = free_port()
    config = root / "config.toml"
    config.write_text(
        f'version=1\n[server]\nport={port}\n[connect]\nenabled = true\npipe_path = "{pipe}"\n'
    )
    env = dict(os.environ, HOME=str(home), TMUX_TMPDIR=str(root))
    for key in ENV_KEYS:
        env.pop(key, None)
    origin = f"http://127.0.0.1:{port}"
    log = (root / "server.log").open("w")
    server = subprocess.Popen(
        [binary, "serve", "--config", str(config)],
        env=env,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    session = f"rct-connect-{os.getpid()}"
    try:
        token = owner_token(home)
        for _ in range(100):
            try:
                api(origin, token, "GET", "/api/health")
                break
            except OSError:
                time.sleep(0.1)
        status = api(origin, token, "GET", "/api/connect/status")
        assert status["running"] is True, f"remote access did not start: {status}"
        assert status["pairState"] == "none", status
        assert status["pairUri"] == "", "starting remote access issued a code"
        for _ in range(3):
            polled = api(origin, token, "GET", "/api/connect/status")
            assert polled["pairUri"] == "", "a status poll issued a code"
        print("HTTP contract passed: starting and polling issue no code.")

        # The browser makes the first code through the real panel.
        script = root / "connect-panel.js"
        script.write_text(
            (HERE / "connect-panel-browser.js")
            .read_text()
            .replace("ORIGIN", origin)
            .replace("TOKEN", token)
        )
        browser(root, session, "open", f"{origin}/#token={token}")
        result = browser(root, session, "run-code", f"--filename={script}")
        print(result.split("### Ran")[0].strip())

        # After the panel's own steps, the server holds a live code and polls keep it.
        live = api(origin, token, "GET", "/api/connect/status")
        assert live["pairState"] == "live", live
        assert live["pairUri"].startswith("remote-come-troll://pair?"), live
        assert 0 < live["pairExpires"] - int(time.time() * 1000) <= 600_000, (
            "expiry is not the ten minute window"
        )
        assert (
            api(origin, token, "GET", "/api/connect/status")["pairUri"]
            == live["pairUri"]
        ), "a poll replaced the live code"
        # The route itself replaces the code and reports the new state.
        replaced = api(origin, token, "POST", "/api/connect/pair")
        assert replaced["pairState"] == "live", replaced
        assert replaced["pairUri"] != live["pairUri"], (
            "pair did not replace the live code"
        )
        print("Connect panel and HTTP checks passed.")
    finally:
        subprocess.run(
            ["playwright-cli", f"-s:{session}", "close"],
            cwd=root,
            capture_output=True,
            text=True,
        )
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
        log.close()


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2])
