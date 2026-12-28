#!/usr/bin/env python3
"""Check POST /api/sessions with real server, real tmux and stand-in agents.

Run after `cargo build --bin rc-troll`:

    python3 tests/new-session-probe.py target/debug/rc-troll

The fake agents print the trust prompts of Claude Code and Codex. They write the hook
event or client registry record that the real clients write. The probe needs no account
and sends nothing out.
"""

import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

AGENTS = """
import json, os, socket, sys, time, uuid
from pathlib import Path
agent = Path(sys.argv[0]).name
if agent == "claude" and "--json" in sys.argv:
    print("[]", flush=True)
    sys.exit(0)

def write_event(agent, session, title):
    home = Path(os.environ["HOME"])
    state = home / ".local/state/rc-troll"
    host = socket.gethostname().removesuffix(".local")
    day = time.strftime("%Y-%m-%d")
    path = state / "hosts" / f"{host}-{day}.jsonl"
    path.parent.mkdir(parents=True, exist_ok=True)
    record = {
        "v": 1,
        "ts": time.time(),
        "agent": agent,
        "agent_pid": os.getpid(),
        "tmux": os.environ.get("TMUX_PANE", ""),
        "cwd": os.getcwd(),
        "event": "SessionStart",
        "session": session,
        "title": title,
    }
    with path.open("a") as stream:
        stream.write(json.dumps(record) + "\\n")

if agent == "codex" and "--dangerously-bypass-hook-trust" not in sys.argv:
    print(
        "Hooks need review\\n1 hook is new or changed.\\n"
        "Hooks can run outside the sandbox after you trust them.\\n\\n"
        "› 1. Review hooks\\n  2. Trust all and continue\\n"
        "  3. Continue without trusting (hooks won't run)",
        flush=True,
    )
    time.sleep(300)
    sys.exit(0)
if agent == "claude":
    print(
        "Trust this folder?\\n\\n› No, exit\\n  Yes, I trust this folder\\n\\n"
        "enter to confirm · esc to cancel",
        flush=True,
    )
    if b"\\x1b[B" not in sys.stdin.buffer.read(4):
        time.sleep(300)
        sys.exit(0)
    session = str(uuid.uuid4())
    path = Path(os.environ["HOME"]) / ".claude/sessions" / f"{os.getpid()}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps(
            {
                "sessionId": session,
                "pid": os.getpid(),
                "cwd": os.getcwd(),
                "tmux": os.environ.get("TMUX_PANE", ""),
                "name": "Fake Claude",
            }
        )
    )
    write_event("claude", session, "Fake Claude")
    time.sleep(300)
    sys.exit(0)
session = str(uuid.uuid4())
write_event(agent, session, f"Fake {agent}")
time.sleep(300)
"""


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_for(what, ready, seconds=15):
    end = time.time() + seconds
    while time.time() < end:
        value = ready()
        if value:
            return value
        time.sleep(0.15)
    raise AssertionError(f"timed out: {what}")


def check(binary):
    root = Path(tempfile.mkdtemp(prefix="rct-new-session-", dir="/tmp")).resolve()
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    state = home / ".local/state/rc-troll"
    for folder in (home, project, bin_dir, state, home / ".claude/sessions"):
        folder.mkdir(parents=True, exist_ok=True)
    for name in ("alpha", "Beta", ".hidden"):
        (project / name).mkdir()
    (project / "note.txt").write_text("file")
    (home / "work").mkdir()
    (home / "readme.txt").write_text("file")
    for name in ("claude", "codex", "pi"):
        script = bin_dir / name
        script.write_text(f"#!{sys.executable}\n{AGENTS}")
        script.chmod(0o755)
    port = free_port()
    config = root / "config.toml"
    config.write_text(
        f'version=1\n[server]\nport={port}\n[agents]\nstate_dir="{state}"\n'
    )
    device_token = "d" * 64
    trust = state / "trust.json"
    trust.write_text(
        json.dumps(
            {
                "version": 1,
                "devices": [
                    {
                        "peer": "a" * 64,
                        "token_hash": hashlib.sha256(device_token.encode()).hexdigest(),
                    }
                ],
                "revoked": [],
                "configured": [],
            }
        )
    )
    trust.chmod(0o600)
    env = {
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "HOME": str(home),
        "TERM": "xterm-256color",
        "LANG": "en_US.UTF-8",
        "SHELL": "/bin/sh",
        "TMUX_TMPDIR": str(root),
    }
    log = (root / "server.log").open("w")
    server = subprocess.Popen(
        [str(binary), "serve", "--no-connect", "--config", str(config)],
        env=env,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    try:
        wait_for(
            "the server",
            lambda: health(port),
            seconds=20,
        )
        owner = (state / "owner.token").read_text().strip()

        def call(body, token=owner):
            request = urllib.request.Request(
                f"http://127.0.0.1:{port}/api/sessions",
                data=json.dumps(body).encode(),
                method="POST",
                headers={
                    "Authorization": f"Bearer {token}",
                    "Content-Type": "application/json",
                    "Origin": f"http://127.0.0.1:{port}",
                },
            )
            try:
                with urllib.request.urlopen(request, timeout=60) as reply:
                    return reply.status, json.loads(reply.read())
            except urllib.error.HTTPError as error:
                return error.code, json.loads(error.read())

        def state_now():
            request = urllib.request.Request(
                f"http://127.0.0.1:{port}/api/state",
                headers={"Authorization": f"Bearer {owner}"},
            )
            with urllib.request.urlopen(request, timeout=10) as reply:
                return json.loads(reply.read())

        def folders(query, token=owner):
            request = urllib.request.Request(
                f"http://127.0.0.1:{port}/api/folders?{query}",
                headers={
                    "Authorization": f"Bearer {token}",
                    "Origin": f"http://127.0.0.1:{port}",
                },
            )
            try:
                with urllib.request.urlopen(request, timeout=10) as reply:
                    return reply.status, json.loads(reply.read())
            except urllib.error.HTTPError as error:
                return error.code, json.loads(error.read())

        resolved = project.resolve()
        status, answer = folders(
            f"host=Local&path={urllib.parse.quote(str(resolved), safe='')}"
        )
        assert status == 200, (status, answer)
        assert answer["path"] == str(resolved), answer
        assert answer["parent"] == str(resolved.parent), answer
        assert [item["name"] for item in answer["folders"]] == [
            "alpha",
            "Beta",
        ], answer
        assert all(
            item["path"].startswith(str(resolved) + "/") for item in answer["folders"]
        ), answer
        assert answer["truncated"] is False, answer

        status, answer = folders(
            f"host=Local&path={urllib.parse.quote(str(resolved), safe='')}",
            token=device_token,
        )
        assert status == 200, (status, answer)
        assert answer["path"] == str(resolved), answer

        status, answer = folders("host=Local")
        assert status == 200, (status, answer)
        assert answer["path"] == str(home.resolve()), answer
        assert "work" in [item["name"] for item in answer["folders"]], answer
        assert all(not item["name"].startswith(".") for item in answer["folders"]), (
            answer
        )

        status, answer = folders(
            "host=Local&path=" + urllib.parse.quote(str(project / "note.txt"), safe="")
        )
        assert (status, answer.get("code")) == (400, "cwd"), (status, answer)
        status, answer = folders("host=nowhere")
        assert (status, answer.get("code")) == (400, "host"), (status, answer)
        agent = (state / "agent.token").read_text().strip()
        status, answer = folders("host=Local", token=agent)
        assert status == 401, (status, answer)
        print("ok     folder listing shows child folders and home")

        status, answer = call(
            {"host": "Local", "runtime": "codex", "cwd": str(project)}
        )
        assert (status, answer.get("code")) == (400, "prompt"), (status, answer)

        status, answer = call(
            {
                "host": "Local",
                "runtime": "codex",
                "cwd": str(project),
                "prompt": "Check the tests",
            }
        )
        assert (status, answer.get("code")) == (409, "needs_trust"), (status, answer)
        assert not tmux_sessions(env), "a failed start left a tmux session"

        status, answer = call(
            {
                "host": "Local",
                "runtime": "codex",
                "cwd": str(project),
                "prompt": "Check the tests",
                "trust": True,
            }
        )
        assert status == 200, (status, answer)
        codex = answer["session"]
        assert (codex["runtime"], codex["host"]) == ("codex", "Local"), codex
        assert codex["cwd"] == str(project.resolve()), codex

        status, answer = call(
            {"host": "Local", "runtime": "claude", "cwd": str(project)}
        )
        assert (status, answer.get("code")) == (409, "needs_trust"), (status, answer)

        status, answer = call(
            {
                "host": "Local",
                "runtime": "claude",
                "cwd": str(project),
                "trust": True,
            }
        )
        assert status == 200, (status, answer)
        claude = answer["session"]
        assert (claude["runtime"], claude["host"]) == ("claude", "Local"), claude

        status, answer = call(
            {"host": "Local", "runtime": "pi", "cwd": str(project)},
            token=device_token,
        )
        assert status == 200, (status, answer)
        pi = answer["session"]
        assert (pi["runtime"], pi["host"]) == ("pi", "Local"), pi

        rows = state_now()
        listed = {(row["host"], row["id"]) for row in rows["sessions"]}
        for session in (codex, claude, pi):
            assert ("Local", session["id"]) in listed, (session, listed)
        assert "Local" in rows["hosts"], rows["hosts"]
        print("ok     enrolled phone lists folders and starts Pi")
        print("ok     new session starts Claude, Codex and Pi with explicit trust")
    finally:
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
        log.close()
        subprocess.run(["tmux", "kill-server"], env=env, capture_output=True)
        shutil.rmtree(root)


def health(port):
    try:
        with urllib.request.urlopen(
            f"http://127.0.0.1:{port}/api/health", timeout=1
        ) as reply:
            return reply.status == 200
    except OSError:
        return False


def tmux_sessions(env):
    result = subprocess.run(
        ["tmux", "list-sessions"], env=env, capture_output=True, text=True
    )
    if result.returncode != 0:
        return []
    return [line for line in result.stdout.splitlines() if "rc-troll-" in line]


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    check(Path(sys.argv[1]).resolve())
