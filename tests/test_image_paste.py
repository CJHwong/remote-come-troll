"""Real private tmux with a throwaway agent, simulated transports and no clipboard access."""

import fcntl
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
        self.addCleanup(self.tmux, "kill-server")
        self.wait(
            lambda: (
                self.tmux(
                    "display-message", "-p", "-t", "test:", "#{pane_current_command}"
                )
                == "codex"
            )
        )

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

    def connect(self, via, *args):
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
            [BINARY, "attach", "--socket", self.socket, "--via", via, "sample", *args],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=self.env,
        )
        self.addCleanup(self.close, proc)
        self.wait(
            lambda: (
                proc.poll() is not None
                or self.tmux("list-clients", "-F", "#{client_pid}")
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
