#!/usr/bin/env python3
"""Verify desktop and mobile browser input with playwright-cli and a private tmux server.

Build rc-troll, then run `python3 tests/terminal-keyboard-probe.py target/debug/rc-troll`.
"""

import argparse
import base64
import json
import os
import re
from pathlib import Path
import shlex
import socket
import subprocess
import tempfile
import time
from urllib.request import Request, urlopen


def owner_token(home):
    path = home / ".local/state/rc-troll/owner.token"
    for _ in range(100):
        try:
            token = path.read_text().strip()
        except FileNotFoundError:
            token = ""
        if len(token) == 64:
            return token
        time.sleep(0.05)
    raise AssertionError("The private server did not issue an owner token.")


def authorized(url, token, timeout=5):
    request = Request(url, headers={"Authorization": f"Bearer {token}"})
    return urlopen(request, timeout=timeout)


def browser(root, session, *args):
    result = subprocess.run(
        ["playwright-cli", f"-s:{session}", *args],
        cwd=root,
        text=True,
        capture_output=True,
        timeout=75,
    )
    if result.returncode or "### Error" in result.stdout:
        raise AssertionError(result.stdout + result.stderr)
    return result.stdout


def wait_for_pane(origin, pane, process, token):
    for _ in range(100):
        if process.poll() is not None:
            raise AssertionError("The private server exited before serving the pane.")
        try:
            with authorized(
                origin + "/api/sessions/probe/screen", token, timeout=3
            ) as response:
                if json.load(response)["paneId"] == pane:
                    return
        except OSError:
            time.sleep(0.05)
    raise AssertionError("The private terminal did not appear.")


def check_console_scope(origin, token):
    for endpoint in ("state", "events"):
        url = f"{origin}/api/{endpoint}?session=standalone&once=1"
        with authorized(url, token) as response:
            if endpoint == "events":
                payload = next(
                    line[5:] for line in response if line.startswith(b"data:")
                )
                data = json.loads(payload)
            else:
                data = json.load(response)
        assert data["selected"] is None
        assert {s["id"] for s in data["sessions"]} == {"probe"}


def exercise_browser(root, origin, token, capture):
    code = Path(__file__).with_name("terminal-keyboard-browser.js").read_text()
    script = root / "exercise.js"
    session = f"rct-keyboard-{os.getpid()}"
    try:
        # Bootstrap the HttpOnly session cookie from the fragment, then let the
        # scripts navigate to the plain origin on the same cookie.
        browser(root, session, "open", f"{origin}/#token={token}")
        time.sleep(0.5)
        offline = root / "offline.js"
        offline.write_text(
            Path(__file__)
            .with_name("offline-browser.js")
            .read_text()
            .replace("ORIGIN", origin)
            .replace("TOKEN", token)
        )
        result = browser(root, session, "run-code", f"--filename={offline}")
        print(result.split("### Ran")[0].strip())
        same_id = root / "same-id.js"
        same_id.write_text(
            Path(__file__)
            .with_name("same-id-browser.js")
            .read_text()
            .replace("ORIGIN", origin)
            .replace("TOKEN", token)
        )
        result = browser(root, session, "run-code", f"--filename={same_id}")
        print(result.split("### Ran")[0].strip())
        blocks = root / "code-blocks.js"
        blocks.write_text(
            Path(__file__)
            .with_name("code-block-browser.js")
            .read_text()
            .replace("ORIGIN", origin)
            .replace("TOKEN", token)
        )
        result = browser(root, session, "run-code", f"--filename={blocks}")
        assert "Code block checks passed." in result, result
        print("Code block checks passed.")
        commands = root / "run-command.js"
        commands.write_text(
            Path(__file__)
            .with_name("run-command-browser.js")
            .read_text()
            .replace("ORIGIN", origin)
            .replace("TOKEN", token)
        )
        result = browser(root, session, "run-code", f"--filename={commands}")
        assert "Run command checks passed." in result, result
        print("Run command checks passed.")
        for mobile in (False, True):
            offset = capture.stat().st_size
            script.write_text(
                code.replace("VIEWPORT", json.dumps(mobile))
                .replace("ORIGIN", origin)
                .replace("TOKEN", token)
            )
            browser(root, session, "run-code", f"--filename={script}")
            expected = (b"mb" if mobile else b"pc") + b"\x1b[D" + "台灣".encode()
            expected += b"\x1b[200~line1\nline2\x1b[201~\x03\rXR"
            for _ in range(50):
                received = capture.read_bytes()[offset:]
                if received == expected:
                    break
                time.sleep(0.02)
            assert received == expected, (received, expected)
            print(
                f"{'Mobile touch emulation' if mobile else 'Desktop'} passed exact terminal bytes and reconnect."
            )
    finally:
        browser(root, session, "close")


def exercise_images(root, origin, token, capture):
    code = Path(__file__).with_name("image-composer-browser.js").read_text()
    script = root / "images.js"
    session = f"rct-images-{os.getpid()}"
    try:
        browser(root, session, "open", f"{origin}/#token={token}")
        time.sleep(0.5)
        browser(root, session, "open", "about:blank")
        for mobile in (False, True):
            offset = capture.stat().st_size
            script.write_text(
                code.replace("VIEWPORT", json.dumps(mobile))
                .replace("ORIGIN", origin)
                .replace("TOKEN", token)
            )
            result = browser(root, session, "run-code", f"--filename={script}")
            received = capture.read_bytes()[offset:]
            match = re.match(
                rb"\x1b\[200~([^\x1b]+)\x1b\[201~"
                + (b"" if mobile else rb"\x1b\[200~Review this\x1b\[201~")
                + rb"\r",
                received,
            )
            assert match, repr(received[:256])
            file = Path(os.fsdecode(match[1]))
            assert file.parent.samefile(root / "home/.local/state/rc-troll/images")
            assert (
                file.stat().st_size <= 256 * 1024
                and file.stat().st_mode & 0o777 == 0o600
            )
            # Each card is a separate Cmd+V, followed by one final Enter.
            first = "Build log\n" + "step\t台灣\n" * 9
            second = "<script>throw Error()</script>" + "z" * 1000
            expected = [first.encode()]
            replay = received[match.end() :]
            parts = re.findall(rb"\x1b\[200~([^\x1b]+)\x1b\[201~", replay)
            if not mobile:
                assert len(parts) == 4
                middle = Path(os.fsdecode(parts[1]))
                assert middle.parent.samefile(file.parent) and middle.is_file()
                # A text without a new line at its end gets one before the next part.
                expected += [parts[1], second.encode() + b"\n", b"Compare\nthese"]
            assert parts == expected
            assert (
                replay
                == b"".join(b"\x1b[200~" + block + b"\x1b[201~" for block in expected)
                + b"\r"
            )
            print("Image transfer", result.split("### Ran")[0].strip())
            print(
                "Verified pasted text previews, removal, editing and exact tmux input."
            )
    finally:
        browser(root, session, "close")


def image_transcript(home):
    project = home / ".claude/projects/test"
    project.mkdir(parents=True)

    def screenshot(name):
        path = Path(__file__).resolve().parents[1] / "docs/assets" / name
        return {
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": "image/png",
                "data": base64.b64encode(path.read_bytes()).decode(),
            },
        }

    panel = screenshot("macos-panel.png")
    sidebar = screenshot("tmux-sidebar.png")
    records = [
        {"type": "user", "message": {"content": [sidebar]}},
        {
            "type": "user",
            "message": {
                "content": [
                    panel,
                    sidebar,
                    {
                        "type": "text",
                        "text": "Compare [Image #1] with [Image #2]. Do the session colors match?",
                    },
                ],
            },
        },
        {
            "type": "assistant",
            "message": {"content": [{"type": "text", "text": "See `notes.md`."}]},
        },
    ]
    (project / "probe.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))


def check(binary, root, images=False):
    home = root / "home"
    home.mkdir()
    env = dict(os.environ, HOME=str(home), TMUX_TMPDIR=str(root))
    for key in (
        "TMUX",
        "TMUX_PANE",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "RC_TROLL_DIR",
        "RC_TROLL_MEMORY",
    ):
        env.pop(key, None)

    def tmux(*args):
        return subprocess.check_output(["tmux", *args], env=env, text=True).strip()

    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    config = root / "config.toml"
    config.write_text(f"version=1\n[server]\nport={port}\n")
    capture = root / "input"
    command = (
        f"stty raw -echo; printf '\\033[?2004h'; exec cat > {shlex.quote(str(capture))}"
    )
    info = tmux(
        "-f", "/dev/null", "new-session", "-dP", "-F", "#{pane_id} #{pane_pid}", command
    )
    try:
        pane, pid = info.split()
        directory = home / ".claude/sessions"
        directory.mkdir(parents=True)
        (directory / f"{pid}.json").write_text(
            json.dumps(
                {
                    "sessionId": "probe",
                    "pid": int(pid),
                    "cwd": str(root),
                    "tmux": pane,
                    "status": "idle",
                }
            )
        )
        if images:
            (root / "notes.md").write_text("Session notes.\n")
            image_transcript(home)
            other, opid = tmux(
                "new-window", "-dP", "-F", "#{pane_id} #{pane_pid}", "sleep 120"
            ).split()
            (directory / f"{opid}.json").write_text(
                json.dumps(
                    {
                        "sessionId": "other",
                        "pid": int(opid),
                        "tmux": other,
                        "cwd": str(root),
                        "status": "idle",
                    }
                )
            )
            tool = root / "claude-probe"
            tool.write_text(f"""#!/bin/sh
printf '['
cat "{directory}/{pid}.json"
printf ']'
""")
            tool.chmod(0o700)
            with config.open("a") as f:
                f.write(f'[agents]\nclaude_bin="{tool}"\n')
        else:
            # This Python process is alive, but outside the private tmux server.
            events = home / ".local/state/rc-troll/hosts"
            events.mkdir(parents=True)
            host = socket.gethostname().removesuffix(".local")
            record = {
                "session": "standalone",
                "agent": "codex",
                "agent_pid": os.getpid(),
                "event": "Stop",
                "ts": int(time.time()),
            }
            (events / f"{host}-2099-01-01.jsonl").write_text(json.dumps(record) + "\n")
            all_rows = json.loads(
                subprocess.check_output(
                    [binary, "serve", "--config", config, "--discover"],
                    env=env,
                    timeout=15,
                )
            )
            assert {s["id"] for s in all_rows} == {"probe", "standalone"}
        process = subprocess.Popen(
            [binary, "serve", "--no-connect", "--config", config],
            env=env,
            stdout=subprocess.DEVNULL,
        )
        try:
            origin = f"http://127.0.0.1:{port}"
            token = owner_token(home)
            wait_for_pane(origin, pane, process, token)
            if not images:
                check_console_scope(origin, token)
            (exercise_images if images else exercise_browser)(
                root, origin, token, capture
            )
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    finally:
        tmux("kill-server")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--images", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rct-keyboard-") as directory:
        check(args.binary.resolve(), Path(directory), args.images)
