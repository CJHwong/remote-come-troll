#!/usr/bin/env python3
"""Check the plan usage strip against an isolated server and fake tools.

Run after `cargo build --bin rc-troll`:

    python3 tests/usage-panel-probe.py target/debug/rc-troll

The server reads usage through fake `claude` and `codex` programs first on its
search path. The fake Claude plan reports only a weekly limit, which is the case
that must draw one wide bar. The probe never starts a real agent and never reads
Ollama. playwright-cli drives the page. Everything runs in a temporary home.
"""

import json
import os
import socket
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError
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
CLAUDE_RESULT = (
    "Current week (all models): 99% used · resets Dec 19 at 11am (UTC)\n"
    "Current week (Fable): 0% used · resets Dec 19 at 11am (UTC)\n"
)
# Answers `claude --safe-mode -p /usage --output-format json`, whatever the flags.
FAKE_CLAUDE = "#!/bin/sh\ncat <<'EOF'\n{report}\nEOF\n"
# Speaks the two calls of `codex app-server`: initialize, then the rate limits.
FAKE_CODEX = """#!/bin/sh
read first
echo '{"id":1,"result":{}}'
read second
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":30,"windowDurationMins":300,"resetsAt":%d},"secondary":{"usedPercent":52,"windowDurationMins":10080,"resetsAt":%d}}}}'
"""


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def install(directory, name, body):
    path = directory / name
    path.write_text(body)
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


def fake_tools(directory):
    directory.mkdir()
    report = {"type": "result", "is_error": False, "result": CLAUDE_RESULT}
    install(directory, "claude", FAKE_CLAUDE.format(report=json.dumps(report)))
    soon = int(time.time())
    install(directory, "codex", FAKE_CODEX % (soon + 3600, soon + 86400))


def status(origin, token, path):
    headers = {"Authorization": f"Bearer {token}"} if token else {}
    try:
        with urlopen(Request(origin + path, headers=headers), timeout=5) as response:
            return response.status, json.loads(response.read())
    except HTTPError as error:
        return error.code, None


def wait_for_token(home):
    path = home / ".local/state/rc-troll/owner.token"
    for _ in range(100):
        if path.exists() and path.read_text().strip():
            return path.read_text().strip()
        time.sleep(0.1)
    raise AssertionError("The isolated server did not issue an owner token.")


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


def main(binary):
    root = Path(tempfile.mkdtemp(prefix="rct-usage-"))
    home = root / "home"
    home.mkdir()
    tools = root / "tools"
    fake_tools(tools)
    port = free_port()
    config = root / "config.toml"
    config.write_text(
        f'version=1\n[server]\nport={port}\n[usage]\nproviders = ["codex", "claude"]\n'
    )
    env = dict(
        os.environ,
        HOME=str(home),
        TMUX_TMPDIR=str(root),
        PATH=f"{tools}:/usr/bin:/bin",
    )
    for key in ENV_KEYS:
        env.pop(key, None)
    origin = f"http://127.0.0.1:{port}"
    log = (root / "server.log").open("w")
    server = subprocess.Popen(
        [binary, "serve", "--no-connect", "--config", str(config)],
        env=env,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    session = f"rct-usage-{os.getpid()}"
    try:
        token = wait_for_token(home)
        for _ in range(100):
            try:
                status(origin, "", "/api/health")
                break
            except OSError:
                time.sleep(0.1)
        code, _ = status(origin, "", "/api/usage")
        assert code == 401, f"/api/usage without a session answered {code}"
        for _ in range(100):
            code, body = status(origin, token, "/api/usage")
            machines = body["machines"] if body else []
            if machines and machines[0]["readAt"]:
                break
            time.sleep(0.2)
        assert [m["host"] for m in machines] == ["Local"], machines
        states = [(r["provider"], r["state"]) for r in machines[0]["readings"]]
        assert states == [("codex", "working"), ("claude", "working")], states
        print("HTTP contract passed: a session is required, and the fakes read.")

        script = root / "usage-panel.js"
        script.write_text(
            (HERE / "usage-panel-browser.js")
            .read_text()
            .replace("ORIGIN", origin)
            .replace("TOKEN", token)
        )
        browser(root, session, "open")
        result = browser(root, session, "run-code", f"--filename={script}")
        assert "Usage strip checks passed." in result, result
        print("Usage strip checks passed.")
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
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
