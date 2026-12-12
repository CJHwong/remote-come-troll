#!/usr/bin/env python3
"""Check the remote install against a fake ssh that runs the other end here."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[1]

BINARY = Path(os.environ.get("RC_TROLL_TEST_BINARY", REPO / "target/debug/rc-troll"))

# The fake ssh drops this environment, the way a real login on another machine
# starts clean, and runs the remote command in a home of its own. A Mac login
# shell is zsh, where some names a plain sh allows are read-only.
FAKE_SSH = """#!/bin/sh
printf '%s\\n' "$@" > "$FAKE_HOME/ssh-args"
for command in "$@"; do :; done
exec env -i TMPDIR="$FAKE_HOME" HOME="$FAKE_HOME" PATH=/usr/bin:/bin /bin/zsh -c "$command"
"""


class RemoteInstallTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.home = self.root / "home"
        self.home.mkdir()
        tools = self.root / "tools"
        tools.mkdir()
        ssh = tools / "ssh"
        ssh.write_text(FAKE_SSH)
        ssh.chmod(0o755)
        self.environment = dict(
            os.environ, PATH=f"{tools}:{os.environ['PATH']}", FAKE_HOME=str(self.home)
        )

    def install(self, *arguments):
        return subprocess.run(
            [str(BINARY), "setup", "--json", *arguments],
            env=self.environment,
            capture_output=True,
            text=True,
        )

    def test_dry_run_writes_nothing_on_the_other_machine(self):
        result = self.install("--remote", "peer")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(json.loads(result.stdout)["runtime"])
        arguments = (self.home / "ssh-args").read_text().splitlines()
        self.assertIn("BatchMode=yes", arguments)
        self.assertIn("ClearAllForwardings=yes", arguments)
        self.assertIn("peer", arguments)
        self.assertFalse((self.home / ".local").exists())

    def test_apply_deploys_into_the_other_home_and_leaves_no_copy(self):
        result = self.install("--remote", "peer", "--apply")
        self.assertEqual(result.returncode, 0, result.stderr)
        deployed = self.home / ".local/state/rc-troll/bin"
        self.assertEqual((deployed / "rc-troll").read_bytes(), BINARY.read_bytes())
        self.assertEqual([f.name for f in deployed.iterdir()], ["rc-troll"])
        self.assertTrue(json.loads(result.stdout)["marketplace"])
        self.assertFalse((self.home / ".claude/settings.json").exists())
        self.assertFalse((self.home / ".codex/config.toml").exists())
        self.assertEqual(
            sorted(p.name for p in self.home.iterdir()), [".local", "ssh-args"]
        )

    def test_a_host_that_reads_as_an_option_is_refused(self):
        result = self.install("--remote", "-oProxyCommand=true")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.home / "ssh-args").exists())

    def test_local_config_flags_do_not_mix_with_a_remote(self):
        result = self.install("--remote", "peer", "--codex-home", str(self.root))
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.home / "ssh-args").exists())


if __name__ == "__main__":
    unittest.main()
