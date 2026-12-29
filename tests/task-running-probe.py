#!/usr/bin/env python3
"""Running background tasks in the web console, against an isolated server and tmux.

Run after `cargo build --bin rc-troll`:

    python3 tests/task-running-probe.py target/debug/rc-troll

Two fixture sessions run in a private tmux server with a temporary home. The probe
records their turns through the real recorder. playwright-cli reads the list and opens
the running task. It never starts a real agent.
"""

import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from datetime import UTC, datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location(
    "status_clear_probe", HERE / "status-clear-probe.py"
)
SHARED = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SHARED)

COMMAND = "for part in unit native; do\n  " + "gate " * 60 + "\ndone # last word"


def transcript(home, output):
    call = {
        "type": "tool_use",
        "id": "call",
        "name": "Bash",
        "input": {"command": COMMAND, "run_in_background": True},
    }
    result = {
        "type": "tool_result",
        "tool_use_id": "call",
        "content": "Command running in background with ID: gate1. "
        f"Output is being written to: {output}.",
    }
    stamp = datetime.fromtimestamp(time.time() - 240, UTC).isoformat()
    folder = home / ".claude/projects/test"
    folder.mkdir(parents=True)
    records = [
        {"type": "assistant", "message": {"content": [call]}},
        {"type": "user", "message": {"content": [result]}},
    ]
    lines = [json.dumps(dict(record, timestamp=stamp)) + "\n" for record in records]
    (folder / "busy.jsonl").write_text("".join(lines))


def recorder(binary, env, pids):
    def record(session, event, tasks=0):
        payload = {"hook_event_name": event, "session_id": session}
        if event == "Stop":
            task = {"type": "shell", "status": "running", "command": COMMAND}
            payload["background_tasks"] = [task] * tasks
        subprocess.run(
            [binary, "hook", "claude"],
            input=json.dumps(payload),
            text=True,
            check=True,
            timeout=10,
            env=dict(env, AGENT_HOOK_AGENT_PID=str(pids[session])),
        )

    return record


def drive(root, origin, token, steps):
    template = (HERE / "task-running-browser.js").read_text()
    session = f"rct-tasks-{os.getpid()}"
    try:
        SHARED.browser(root, session, "open")
        for step, prepare in steps:
            prepare()
            script = root / f"{step}.js"
            script.write_text(
                template.replace("ORIGIN", origin)
                .replace("TOKEN", token)
                .replace("STEP", step)
            )
            result = SHARED.browser(root, session, "run-code", f"--filename={script}")
            passed = f"Task step {step} passed."
            assert passed in result, result
            print(passed)
    finally:
        subprocess.run(
            ["playwright-cli", f"-s:{session}", "close"], cwd=root, capture_output=True
        )


def check(binary, root):
    home = root / "home"
    home.mkdir()
    env = dict(os.environ, HOME=str(home), TMUX_TMPDIR=str(root))
    for key in (*SHARED.ENV_KEYS, "AGENT_HOOK_AGENT_PID"):
        env.pop(key, None)

    def tmux(*args):
        return subprocess.check_output(
            ["tmux", "-f", "/dev/null", *args], env=env, text=True
        ).strip()

    # The real place, outside the home of the probe. The folder name is unique to this run.
    project = Path(f"/tmp/claude-{os.getuid()}") / root.name
    output = project / "busy/tasks/gate1.output"
    output.parent.mkdir(parents=True)
    output.write_text("first line\n")
    transcript(home, output)
    port = SHARED.free_port()
    config = root / "config.toml"
    config.write_text(f"version=1\n[server]\nport={port}\n")
    server = None
    try:
        tmux("new-session", "-d", "sleep 300")
        pids = {
            name: SHARED.start_session(tmux, home, name)[0]
            for name in ("busy", "quiet")
        }
        record = recorder(binary, env, pids)
        record("busy", "Stop", tasks=1)
        record("quiet", "Stop")
        server = subprocess.Popen(
            [binary, "serve", "--no-connect", "--config", str(config)],
            env=env,
            stdout=subprocess.DEVNULL,
        )
        token = SHARED.wait_for_token(home)
        SHARED.wait_for_listener(port)

        def grow():
            with output.open("a") as stream:
                stream.write("second line\n")

        steps = (
            ("ring", lambda: None),
            ("open", lambda: None),
            ("live", grow),
            ("working", lambda: record("busy", "UserPromptSubmit")),
            ("ended", lambda: record("busy", "Stop")),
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
        shutil.rmtree(project)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory(prefix="rct-tasks-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory))
