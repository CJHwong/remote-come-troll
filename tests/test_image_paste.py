"""Real private tmux with a throwaway agent, simulated transports and no clipboard access."""

import fcntl
import json
import sys
import threading
import os
from pathlib import Path
import pty
import re
import shlex
import shutil
import struct
import subprocess
import tempfile
import termios
import time
import unittest

REPO = Path(__file__).resolve().parents[1]
BINARY = Path(
    os.environ.get("RC_TROLL_TEST_BINARY", REPO / "target/debug/rc-troll")
).resolve()
PNG = (REPO / "plugins/remote-come-troll/.claude-plugin/icon.png").read_bytes()


@unittest.skipUnless(shutil.which("tmux"), "needs tmux")
class Paste(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory(prefix="rct-capture-")
        cls.addClassCleanup(temp.cleanup)
        cls.agent = Path(temp.name).resolve() / "codex"
        subprocess.run(
            ["rustc", "-", "-o", cls.agent],
            input=b"use std::io::{self,Read,Write};fn main(){let mut b=[0;1024];loop{let n=io::stdin().read(&mut b).unwrap();if n==0{break}io::stdout().write_all(&b[..n]).unwrap();io::stdout().flush().unwrap();}}",
            check=True,
        )

    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="rct-image-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.socket = self.root / "private.sock"
        self.env = dict(
            HOME=str(self.root),
            SHELL="/bin/sh",
            PATH=str(self.root) + ":" + os.environ["PATH"],
            TERM="xterm-256color",
            LANG="en_US.UTF-8",
            USER=os.environ.get("USER", "test"),
        )
        self.capture = self.root / "capture"
        agent = self.agent
        self.tmux(
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            "test",
            "-x",
            "120",
            "-y",
            "36",
            f"stty raw -echo; printf '\\033[?2004h'; exec {shlex.quote(str(agent))} > {shlex.quote(str(self.capture))}",
        )
        self.addCleanup(self.wait, self.renderer_stopped)
        self.addCleanup(self.tmux, "kill-server")
        self.wait(
            lambda: (
                self.tmux(
                    "display-message", "-p", "-t", "test:", "#{pane_current_command}"
                )
                == "codex"
            )
        )

    def renderer_stopped(self):
        # A renderer can exit on socket disconnect before unlinking its pid file.
        for path in (self.root / ".local/state/rc-troll-tmux").glob("shared-*.pid"):
            try:
                pid = int(path.read_text())
                os.kill(pid, 0)
            except (FileNotFoundError, ProcessLookupError):
                continue
            return False
        return True

    def tmux(self, *args):
        return subprocess.check_output(
            ["tmux", "-S", self.socket, *args], env=self.env, text=True
        ).strip()

    def wait(self, predicate):
        for _ in range(150):
            if predicate():
                return
            time.sleep(0.04)
        self.fail("Timed out waiting for the fixture")

    def connect(self, via, *args, binary=BINARY):
        transport = self.root / via
        script = {
            "ssh": 'exec sh -c "$3"',
            "mosh": 'test "$1" = -- || exit 2; shift 2; exec "$@"',
            "mosh-tailcat": 'shift 2; exec "$@"',
        }[via]
        transport.write_text(
            '#!/bin/sh\nprintf "%s\\n" "$@" > "$HOME/args"\n' + script + "\n"
        )
        transport.chmod(0o700)
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 120, 0, 0))
        proc = subprocess.Popen(
            [binary, "attach", "--socket", self.socket, "--via", via, "sample", *args],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=self.env,
        )
        self.addCleanup(self.close, proc)
        self.wait(
            lambda: (
                proc.poll() is not None
                or self.tmux(
                    "list-clients", "-F", "#{?client_control_mode,,#{client_pid}}"
                )
            )
        )
        if proc.poll() is not None:
            self.fail(os.read(master, 512).decode(errors="replace"))
        self.marker = re.search(
            "paste-login-[0-9a-f]{32}", (self.root / "args").read_text()
        )[0]
        return master

    def close(self, proc):
        if proc.poll() is None:
            proc.terminate()
        try:
            proc.wait(timeout=4)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()

    def receiver(self, other=False):
        proc = subprocess.Popen(
            [
                BINARY,
                "receive-image",
                self.marker if not other else "paste-login-" + "0" * 32,
                str(len(PNG)),
                "--socket",
                self.socket,
            ],
            env=self.env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        for pipe in [proc.stdin, proc.stdout, proc.stderr]:
            self.addCleanup(pipe.close)
        self.addCleanup(self.close, proc)
        return proc

    def run_paste(self, via, *args):
        self.connect(via, *args)
        self.assertEqual(self.receiver(True).communicate(timeout=5)[0], b"PASS\n")
        proc = self.receiver()
        self.assertEqual(proc.stdout.readline(), b"READY\n")
        _, error = proc.communicate(PNG, timeout=6)
        self.assertEqual(proc.returncode, 0, error)
        self.wait(lambda: self.capture.stat().st_size > 0)
        match = re.fullmatch(
            rb"\x1b\[200~([^\x1b]+)\x1b\[201~", self.capture.read_bytes()
        )
        self.assertIsNotNone(match, "paste should be bracketed and never submit")
        path = Path(os.fsdecode(match[1]))
        self.assertEqual(path.read_bytes(), PNG)
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)

    def test_live_upgrade_keeps_login_content_hooks_and_shared_sidebar(self):
        # Direct every tmux invocation, including those inside the installer,
        # at this test's private socket. Never read the macOS clipboard.
        pane, pid = self.tmux(
            "display-message", "-p", "-t", "test:", "#{pane_id} #{pane_pid}"
        ).split()
        self.env.update(
            TMUX=f"{self.socket},0,0", TMUX_PANE=pane, TMUX_TMPDIR=str(self.root)
        )
        self.assertEqual(
            subprocess.check_output(
                ["tmux", "display-message", "-p", "#{socket_path}"],
                env=self.env,
                text=True,
            ).strip(),
            str(self.socket),
        )
        state = self.root / ".local/state/rc-troll"
        runtime = state / "bin/rc-troll"
        sidebar = self.root / ".agents/tmux/rc-troll-tmux"

        def setup(component):
            result = subprocess.run(
                [BINARY, "setup", "--component", component, "--apply", "--json"],
                env=self.env,
                timeout=60,
                capture_output=True,
                text=True,
            )
            self.assertEqual(
                result.returncode, 0, result.stdout[-300:] + result.stderr[-300:]
            )
            return json.loads(result.stdout)

        setup("runtime")
        setup("tmux")
        subprocess.run(
            [sidebar, "--socket", self.socket, "--session", "test", "enable"],
            env=self.env,
            check=True,
            timeout=12,
        )
        self.tmux("select-pane", "-t", pane)
        self.env.pop("TMUX")
        self.env.pop("TMUX_PANE")
        self.env["WAYLAND_DISPLAY"] = "test"
        clipboard = self.root / "wl-paste"
        clipboard.write_text('#!/bin/sh\ncat "$HOME/fixture.png"\n')
        clipboard.chmod(0o700)
        (self.root / "fixture.png").write_bytes(PNG)
        ssh = self.root / "ssh"
        ssh.write_text(
            '#!/bin/sh\nfor arg do last=$arg; done\ncase "$last" in *receive-image*) exec sh -c "$last";; *) exit 3;; esac\n'
        )
        ssh.chmod(0o700)
        master = self.connect("mosh-tailcat", "test", binary=runtime)

        def drain():
            try:
                while os.read(master, 16384):
                    pass
            except OSError:
                pass

        threading.Thread(target=drain, daemon=True).start()
        client = self.tmux(
            "list-clients", "-F", "#{?client_control_mode,,#{client_pid}}"
        )
        hook = json.loads(
            (
                state / "marketplace/plugins/remote-come-troll/hooks/hooks.json"
            ).read_text()
        )["hooks"]["Stop"][0]["hooks"][0]["command"]

        def record(event):
            subprocess.run(
                ["/bin/sh", "-c", hook],
                env=dict(
                    self.env,
                    TMUX=f"{self.socket},0,0",
                    TMUX_PANE=pane,
                    CODEX_THREAD_ID="test",
                ),
                input=json.dumps(
                    {"hook_event_name": event, "session_id": "test", "turn_id": "t"}
                ),
                text=True,
                capture_output=True,
                check=True,
                timeout=5,
            )

        record("UserPromptSubmit")
        # Force replacement of both installed executables while the original
        # client and shared renderer still have their inodes open.
        for binary in (runtime, sidebar):
            binary.chmod(0o600)
        previous = runtime.stat().st_ino
        self.env["TMUX"] = f"{self.socket},0,0"
        report = setup("update")
        self.env.pop("TMUX")
        self.assertNotEqual(runtime.stat().st_ino, previous)
        self.assertFalse(report["updateAvailable"])
        self.assertEqual(report["tmux"]["renderers"], 1)
        self.assertEqual(
            self.tmux("display-message", "-p", "-t", pane, "#{pane_pid}"), pid
        )
        self.assertEqual(
            self.tmux("list-clients", "-F", "#{?client_control_mode,,#{client_pid}}"),
            client,
        )
        self.assertIn(
            "1", self.tmux("list-panes", "-F", "#{@shared_sidebar}").splitlines()
        )
        record("Stop")
        events = [
            json.loads(line)["event"]
            for f in (state / "hosts").glob("*.jsonl")
            for line in f.read_text().splitlines()
        ]
        self.assertEqual(events, ["UserPromptSubmit", "Stop"])
        self.tmux("select-pane", "-t", pane)
        if sys.platform.startswith("linux"):
            os.write(master, b"\x16")
        else:
            receiver = self.receiver()
            self.assertEqual(receiver.stdout.readline(), b"READY\n")
            receiver.communicate(PNG, timeout=6)
            self.assertEqual(receiver.returncode, 0)
        self.wait(lambda: self.capture.stat().st_size > 0)
        match = re.fullmatch(
            rb"\x1b\[200~([^\x1b]+)\x1b\[201~", self.capture.read_bytes()
        )
        self.assertIsNotNone(match)
        self.assertTrue(Path(os.fsdecode(match[1])).is_file())

    def test_ssh(self):
        self.run_paste("ssh", "test")

    def test_mosh(self):
        self.run_paste("mosh", "test")

    def test_tailcat(self):
        self.run_paste("mosh-tailcat", "test")

    def test_login_shell_can_enter_tmux_later(self):
        shell = self.root / "login shell"
        shell.write_text(
            '#!/bin/sh\ntest "$1" = -l || exit 3\n'
            'exec tmux -S "$HOME/private.sock" attach -t test\n'
        )
        shell.chmod(0o700)
        self.env["SHELL"] = str(shell)
        self.run_paste("mosh-tailcat", "--shell")

    def test_custom_tmux_command_preserves_arguments(self):
        name = "work 'with spaces'"
        self.tmux("rename-session", "-t", "test", name)
        self.run_paste("ssh", "--tmux", "attach", "-t", name)

    def test_bare_tmux_starts_a_new_session_without_pasting_to_the_old_one(self):
        self.connect("mosh-tailcat", "--tmux")
        self.assertEqual(len(self.tmux("list-sessions").splitlines()), 2)
        self.assertEqual(self.receiver().communicate(timeout=5)[0], b"PASS\n")
        self.assertEqual(self.capture.read_bytes(), b"")

    def test_pane_change_cancels_transfer_and_removes_temporary_image(self):
        self.connect("ssh")
        proc = self.receiver()
        self.assertEqual(proc.stdout.readline(), b"READY\n")
        self.tmux("new-window", "-t", "test:", "sleep 30")
        proc.communicate(PNG, timeout=6)
        self.assertNotEqual(proc.returncode, 0)
        self.assertEqual(self.capture.read_bytes(), b"")
        self.assertFalse(list(self.root.rglob("paste-*.png")))
        self.assertEqual(self.tmux("list-buffers"), "")
        self.assertEqual(self.receiver().communicate(timeout=5)[0], b"PASS\n")
