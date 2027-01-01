#!/usr/bin/env python3
"""Check POST /api/sessions with real server, real tmux and stand-in agents.

Run after `cargo build --bin rc-troll`:

    python3 tests/new-session-probe.py target/debug/rc-troll

The fake agents print the trust prompts of Claude Code and Codex. They write the hook
event or client registry record that the real clients write. The probe needs no account
and sends nothing out.
"""

import ctypes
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
import json, os, shutil, socket, sys, time, uuid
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
if agent == "pi":
    # The server verifies the process name before it types. A line reaches the file only
    # after its Enter.
    home = Path(os.environ["HOME"])
    named = home / "pi"
    if not named.exists():
        named.symlink_to(shutil.which("tee"))
    os.execv(named, ["pi", "-a", str(home / "pi-lines")])
time.sleep(300)
"""

# The real tmux, which answers late after a paste while the file `slow-paste` exists.
SLOW_TMUX = """#!/bin/sh
"{tmux}" "$@"
code=$?
case "$*" in
*paste-buffer*) if [ -e "{root}/slow-paste" ]; then touch "{root}/pasted"; sleep 2; fi ;;
esac
exit $code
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


SLOW_STARTERS = ("claude-slow", "claude-slow-expired")
APP = "io.github.cjhwong.remotecometroll"
JOB = f"{APP}.tmux."


def energy_group(pid):
    """The macOS resource coalition, which is the unit that macOS charges for energy."""
    library = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
    groups = (ctypes.c_uint64 * 5)()
    size = library.proc_pidinfo(pid, 20, ctypes.c_uint64(0), groups, 40)
    assert size > 0, f"could not read the energy group of {pid}"
    return groups[0]


def check_own_group(env, server_pid):
    def tmux(*args):
        return subprocess.check_output(["tmux", *args], env=env, text=True).strip()

    tmux_pid = int(tmux("display-message", "-p", "#{pid}"))
    assert energy_group(server_pid) == energy_group(os.getpid())
    assert energy_group(tmux_pid) != energy_group(server_pid), (
        "the tmux server is in the energy group of the app"
    )
    pane = tmux("new-window", "-dP", "-F", "#{pane_id}", "ulimit -n; sleep 60")
    limit = wait_for("the limit", lambda: tmux("capture-pane", "-pt", pane))
    assert limit == "unlimited" or int(limit) >= 10240, limit
    tmux("kill-pane", "-t", pane)
    jobs = subprocess.check_output(["launchctl", "list"], text=True)
    assert JOB not in jobs, "a tmux start job stayed loaded"
    print("ok     the app starts tmux in its own energy group and removes the job")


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
    wrapper = bin_dir / "claude-extra"
    wrapper.write_text('#!/bin/sh\nexec "$(dirname "$0")/claude" "$@"\n')
    wrapper.chmod(0o755)
    failing = bin_dir / "claude-expired"
    failing.write_text(
        "#!/bin/sh\nprintf 'claude-expired: credential expired\\n' >&2\nexit 11\n"
    )
    failing.chmod(0o755)
    # Both give the client time to go away before the agent starts or fails.
    for name, then in zip(SLOW_STARTERS, ("claude", "claude-expired")):
        script = bin_dir / name
        script.write_text(f'#!/bin/sh\nsleep 3\nexec "$(dirname "$0")/{then}" "$@"\n')
        script.chmod(0o755)
    slow_tmux = bin_dir / "tmux"
    slow_tmux.write_text(SLOW_TMUX.format(tmux=shutil.which("tmux"), root=root))
    slow_tmux.chmod(0o755)
    has_zsh = shutil.which("zsh") is not None
    starters = [
        '[[starter]]\nname="claude-extra"\nruntime="claude"\ncommand="claude-extra"\n',
        '[[starter]]\nname="claude-expired"\nruntime="claude"\ncommand="claude-expired"\n',
        '[[starter]]\nname="claude-office"\nruntime="claude"\ncommand="claude-extra"\n'
        'hosts=["office"]\n',
        *(
            f'[[starter]]\nname="{name}"\nruntime="claude"\ncommand="{name}"\n'
            for name in SLOW_STARTERS
        ),
    ]
    if has_zsh:
        (home / ".zshrc").write_text(
            f'wrapped-claude() {{ exec {bin_dir / "claude"} "$@"; }}\n'
        )
        starters.append(
            '[[starter]]\nname="claude-fn"\nruntime="claude"\nfunction="wrapped-claude"\n'
            'args=["--yes"]\n'
        )
    port = free_port()
    config = root / "config.toml"
    config.write_text(
        f'version=1\n[server]\nport={port}\n[agents]\nstate_dir="{state}"\n'
        + "".join(starters)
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
    if sys.platform == "darwin":
        # LaunchServices gives the app this name. It selects the launchd start.
        env["XPC_SERVICE_NAME"] = f"application.{APP}.probe"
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
        assert len(tmux_sessions(env)) == 1, tmux_sessions(env)
        if sys.platform == "darwin":
            check_own_group(env, server.pid)
        assert len(tmux_windows(env)) == 1, tmux_windows(env)

        status, answer = call(
            {"host": "Local", "runtime": "claude", "cwd": str(project)}
        )
        assert (status, answer.get("code")) == (409, "needs_trust"), (status, answer)
        # A failed start closes only its new window, never the tmux session of the others.
        assert len(tmux_sessions(env)) == 1, tmux_sessions(env)
        assert len(tmux_windows(env)) == 1, tmux_windows(env)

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
        # The second start joins the tmux session that holds the first agent.
        assert len(tmux_sessions(env)) == 1, tmux_sessions(env)
        windows = tmux_windows(env)
        assert len(windows) == 2, windows
        assert len({session for session, _ in windows}) == 1, windows

        status, answer = call(
            {"host": "Local", "runtime": "pi", "cwd": str(project)},
            token=device_token,
        )
        assert status == 200, (status, answer)
        pi = answer["session"]
        assert (pi["runtime"], pi["host"]) == ("pi", "Local"), pi
        assert len(tmux_sessions(env)) == 1, tmux_sessions(env)
        windows = tmux_windows(env)
        assert len(windows) == 3, windows
        assert len({session for session, _ in windows}) == 1, windows

        rows = state_now()
        listed = {(row["host"], row["id"]) for row in rows["sessions"]}
        for session in (codex, claude, pi):
            assert ("Local", session["id"]) in listed, (session, listed)
        assert "Local" in rows["hosts"], rows["hosts"]
        expected = [
            {"name": "claude-extra", "label": "", "runtime": "claude", "hosts": []},
            {"name": "claude-expired", "label": "", "runtime": "claude", "hosts": []},
            {
                "name": "claude-office",
                "label": "",
                "runtime": "claude",
                "hosts": ["office"],
            },
            *(
                {"name": name, "label": "", "runtime": "claude", "hosts": []}
                for name in SLOW_STARTERS
            ),
        ]
        if has_zsh:
            expected.append(
                {"name": "claude-fn", "label": "", "runtime": "claude", "hosts": []}
            )
        assert rows["starters"] == expected, rows

        status, answer = call(
            {
                "host": "Local",
                "runtime": "claude",
                "starter": "missing",
                "cwd": str(project),
                "trust": True,
            }
        )
        assert (status, answer.get("code")) == (400, "starter"), (status, answer)

        before_refused = tmux_windows(env)
        status, answer = call(
            {
                "host": "Local",
                "runtime": "claude",
                "starter": "claude-office",
                "cwd": str(project),
                "trust": True,
            }
        )
        assert (status, answer.get("code")) == (400, "starter"), (status, answer)
        assert "not available on Local" in answer.get("error", ""), answer
        assert tmux_windows(env) == before_refused, tmux_windows(env)

        status, answer = call(
            {
                "host": "Local",
                "runtime": "claude",
                "starter": "claude-extra",
                "cwd": str(project),
                "trust": True,
            }
        )
        assert status == 200, (status, answer)
        extra = answer["session"]
        assert (extra["runtime"], extra["host"]) == ("claude", "Local"), extra
        audit = (state / "logs/audit.log").read_text()
        assert "session.start" in audit and "starter=claude-extra" in audit, audit
        assert f"session={extra['id']}" in audit, audit
        windows = tmux_windows(env)
        assert len(windows) == 4, windows
        assert len({session for session, _ in windows}) == 1, windows
        if has_zsh:
            status, answer = call(
                {
                    "host": "Local",
                    "runtime": "claude",
                    "starter": "claude-fn",
                    "cwd": str(project),
                    "trust": True,
                }
            )
            assert status == 200, (status, answer)
            extra = answer["session"]
            assert (extra["runtime"], extra["host"]) == ("claude", "Local"), extra
            windows = tmux_windows(env)
            assert len(windows) == 5, windows
            assert len({session for session, _ in windows}) == 1, windows
            before_fail = windows
        else:
            before_fail = tmux_windows(env)

        status, answer = call(
            {
                "host": "Local",
                "runtime": "claude",
                "starter": "claude-expired",
                "cwd": str(project),
                "trust": True,
            }
        )
        assert (status, answer.get("code")) == (502, "agent_start"), (status, answer)
        assert "credential expired" in answer.get("detail", ""), answer
        assert tmux_windows(env) == before_fail, tmux_windows(env)
        check_lost_client(env, root, port, owner, pi)
        print("ok     enrolled phone lists folders and starts Pi")
        print("ok     new session starts Claude, Codex and Pi with explicit trust")
        print("ok     a configured starter runs its wrapper in the same tmux session")
        print("ok     a refused starter returns its output and leaves no window")
    finally:
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()
        log.close()
        subprocess.run(["tmux", "kill-server"], env=env, capture_output=True)
        shutil.rmtree(root)


def check_lost_client(env, root, port, owner, pi):
    """A phone that sleeps closes its connection. What it asked for must still end."""
    home = Path(env["HOME"])
    audit = home / ".local/state/rc-troll/logs/audit.log"

    def leave_after(path, body, ready):
        """Send one request and close the connection when `ready` is true."""
        text = json.dumps(body)
        head = (
            f"POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
            f"Origin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {owner}\r\n"
            f"Content-Type: application/json\r\nContent-Length: {len(text)}\r\n\r\n"
        )
        with socket.create_connection(("127.0.0.1", port)) as client:
            client.sendall((head + text).encode())
            wait_for(f"the work of {path}", ready)

    def recorded(*words):
        lines = audit.read_text().splitlines()
        return any(all(word in line for word in words) for line in lines)

    slow = root / "slow-paste"
    slow.touch()
    target = {"expectedHost": "Local", "expectedPaneId": pi["paneId"]}
    leave_after(
        f"/api/sessions/{pi['id']}/messages",
        {"text": "deploy it", "requestId": "lost", **target},
        (root / "pasted").exists,
    )
    slow.unlink()
    lines = home / "pi-lines"
    wait_for(
        "the Enter of a lost client",
        lambda: lines.exists() and "deploy it\n" in lines.read_text(),
    )
    wait_for(
        "the audit line of a lost message",
        lambda: recorded("terminal.messages", pi["id"], "code=ok"),
    )
    print("ok     a message is submitted after its client went away")

    def start(starter):
        before = tmux_windows(env)
        body = {
            "host": "Local",
            "runtime": "claude",
            "starter": starter,
            "cwd": str(root / "project"),
            "trust": True,
        }
        leave_after("/api/sessions", body, lambda: tmux_windows(env) != before)
        return before

    before = start("claude-slow")
    wait_for(
        "the audit line of a lost start",
        lambda: recorded("session.start", "starter=claude-slow "),
        seconds=30,
    )
    assert len(tmux_windows(env)) == len(before) + 1, tmux_windows(env)
    kept = subprocess.check_output(
        ["tmux", "list-windows", "-a", "-F", "#{remain-on-exit}"], env=env, text=True
    )
    assert "on" not in kept.split(), f"a started window keeps its dead pane: {kept}"
    before = start("claude-slow-expired")
    wait_for(
        "the end of a lost failed start",
        lambda: tmux_windows(env) == before,
        seconds=30,
    )
    print("ok     a start ends cleanly after its client went away")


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


def tmux_windows(env):
    result = subprocess.run(
        ["tmux", "list-windows", "-a", "-F", "#{session_name}\t#{window_name}"],
        env=env,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        return []
    return [tuple(line.split("\t", 1)) for line in result.stdout.splitlines()]


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    check(Path(sys.argv[1]).resolve())
