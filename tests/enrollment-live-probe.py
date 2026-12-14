#!/usr/bin/env python3
"""Enroll a phone through a real server and pipe, then revoke it while its stream is open.

Run after `cargo build -p rc-troll -p rc-troll-pipe`:

    python3 tests/enrollment-live-probe.py target/debug/rc-troll target/debug/rc-troll-pipe

The probe starts an isolated server. It issues a code with POST /api/connect/pair and runs the
phone side in cargo (`a_phone_enrolls_from_the_environment`). The device then opens
GET /api/events. Revoking every device must end that stream. Everything runs in a temporary home.
"""

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import Request, urlopen

REPO = Path(__file__).resolve().parent.parent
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


def read_token(path, attempts=200):
    for _ in range(attempts):
        try:
            text = path.read_text().strip()
        except FileNotFoundError:
            text = ""
        if len(text) == 64:
            return text
        time.sleep(0.05)
    raise AssertionError(f"no 64 character token in {path}")


def call(origin, token, method, path, body=None):
    headers = {"Authorization": f"Bearer {token}"}
    data = None
    if method == "POST":
        # State changes must look like a same-origin browser request.
        headers.update(
            {
                "Origin": origin,
                "Sec-Fetch-Site": "same-origin",
                "Content-Type": "application/json",
            }
        )
        data = json.dumps(body or {}).encode()
    request = Request(origin + path, method=method, headers=headers, data=data)
    with urlopen(request, timeout=10) as response:
        return json.loads(response.read())


def open_events(origin, token):
    request = Request(
        origin + "/api/events", headers={"Authorization": f"Bearer {token}"}
    )
    return urlopen(request, timeout=5)


def wait_for_event_frame(stream):
    for _ in range(200):
        line = stream.readline()
        if not line:
            raise AssertionError("the event stream ended before any frame")
        if line.startswith(b"event:"):
            return line.decode().strip()
    raise AssertionError("the event stream sent no frame")


def wait_for_stream_end(stream, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if not stream.readline():
                return True
        except socket.timeout:
            continue
    return False


def browser_phase(root, session, phase):
    script = root / f"device-session-{phase}.js"
    script.write_text(
        (REPO / "tests" / "device-session-browser.js")
        .read_text()
        .replace("PHASE", json.dumps(phase))
    )
    result = subprocess.run(
        ["playwright-cli", f"-s:{session}", "run-code", f"--filename={script}"],
        cwd=root,
        text=True,
        capture_output=True,
        timeout=120,
    )
    if result.returncode or "### Error" in result.stdout:
        raise AssertionError(result.stdout + result.stderr)
    return result.stdout.split("### Ran")[0].strip()


def enroll_phone(ticket, code, output):
    env = dict(os.environ)
    for key in ENV_KEYS:
        env.pop(key, None)
    env.update(RCT_PAIR_TICKET=ticket, RCT_PAIR_CODE=code, RCT_TOKEN_OUT=str(output))
    result = subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "-p",
            "rc-troll-pipe",
            "a_phone_enrolls_from_the_environment",
            "--",
            "--ignored",
            "--nocapture",
        ],
        cwd=REPO,
        env=env,
        text=True,
        capture_output=True,
        timeout=400,
    )
    if result.returncode:
        raise AssertionError(result.stdout[-4000:] + result.stderr[-4000:])


def main(binary, pipe):
    root = Path(tempfile.mkdtemp(prefix="rct-enroll-"))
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
    try:
        owner = read_token(home / ".local/state/rc-troll/owner.token")
        for _ in range(100):
            try:
                call(origin, owner, "GET", "/api/health")
                break
            except OSError:
                time.sleep(0.1)
        status = call(origin, owner, "GET", "/api/connect/status")
        assert status["running"] is True, status
        assert status["pairUri"] == "", "starting remote access issued a code"

        pair = call(origin, owner, "POST", "/api/connect/pair")
        link = urlsplit(pair["pairUri"])
        query = parse_qs(link.query)
        ticket, code = query["ticket"][0], query["code"][0]
        print("Owner issued a pairing code through POST /api/connect/pair.")

        token_file = root / "device.token"
        enroll_phone(ticket, code, token_file)
        device_token = read_token(token_file)
        print("The phone enrolled and kept a device token.")

        after = call(origin, owner, "GET", "/api/connect/status")
        enrolled = [row for row in after["devices"] if row.get("enrolled")]
        assert enrolled, f"no enrolled device in the status: {after['devices']}"
        print(
            f"Status lists {len(enrolled)} enrolled device(s), state {enrolled[0]['state']}."
        )

        stream = open_events(origin, device_token)
        frame = wait_for_event_frame(stream)
        print(f"The device stream sent {frame}.")

        session = f"rct-enroll-{os.getpid()}"
        browser_session = False
        try:
            subprocess.run(
                [
                    "playwright-cli",
                    f"-s:{session}",
                    "open",
                    f"{origin}/#token={device_token}",
                ],
                cwd=root,
                text=True,
                capture_output=True,
                timeout=120,
            )
            browser_session = True
            print(browser_phase(root, session, "signed-in"))

            call(origin, owner, "POST", "/api/connect/revoke", {})
            ended = wait_for_stream_end(stream, 60)
            assert ended, "the device stream stayed open after revoke"
            print("Revoking every device ended the open device stream.")
            print(browser_phase(root, session, "ended"))
        finally:
            if browser_session:
                subprocess.run(
                    ["playwright-cli", f"-s:{session}", "close"],
                    cwd=root,
                    capture_output=True,
                )

        try:
            call(origin, device_token, "GET", "/api/state")
        except HTTPError as error:
            assert error.code in (401, 403), error.code
            print(f"The revoked token is refused with {error.code}.")
        else:
            raise AssertionError("the revoked token still reads state")
        print("Live enrollment, revocation, and console checks passed.")
    finally:
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
        log.close()
        # The folder stays on disk so a failed run keeps its server log.
        print(f"Probe state and server log: {root}")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2])
