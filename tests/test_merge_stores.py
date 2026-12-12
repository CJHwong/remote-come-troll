"""A split store must not be mistaken for a fresh storage migration."""

import fcntl
import json
import os
import subprocess
import sys
import tempfile
import unittest
from datetime import date, timedelta
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"


class SplitStoreTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name).resolve()
        self.old = self.home / ".local/state/agent-stat"
        self.new = self.home / ".local/state/rc-troll"
        for path in (self.old, self.new):
            (path / "hosts").mkdir(parents=True)
        (self.new / "bin").mkdir()
        (self.new / "bin/rc-troll").touch()
        self.host = os.uname().nodename.removesuffix(".local")
        self.name = f"{self.host}-{date.today()}.jsonl"
        self.a = self.old / "hosts" / self.name
        self.b = self.new / "hosts" / self.name

    def run_tool(self, *args, migrate=False, success=True):
        command = [
            sys.executable,
            SCRIPTS / ("migrate-storage.py" if migrate else "merge-stores.py"),
            *args,
        ]
        result = subprocess.run(
            command,
            env=dict(os.environ, HOME=str(self.home)),
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode == 0, success, result.stderr)
        return result.stdout

    def test_v1_marker_and_unmarked_split_stores_are_verified_without_swapping(self):
        self.a.write_bytes(b'{"ts":1}\n')
        self.b.write_bytes(self.a.read_bytes() + b'{"ts":2}\n')
        for marker in (False, True):
            if marker:
                (self.new / "migration-complete.json").write_text(
                    json.dumps(
                        {"protocol": 1, "old": str(self.old), "new": str(self.new)}
                    )
                )
            self.assertIn("Missing distinct events: 0", self.run_tool(migrate=True))
            self.run_tool("--apply", migrate=True, success=False)
            self.assertFalse((self.old / "hosts").is_symlink())
            self.assertEqual(self.b.read_bytes(), b'{"ts":1}\n{"ts":2}\n')

    def test_import_ignores_foreign_and_expired_logs_and_preserves_new_duplicates(self):
        self.a.write_bytes(b'{"ts":1}\n{"ts":2}\n')
        self.b.write_bytes(b'{"ts":2}\n{"ts":2}\n')
        previous = self.b.read_bytes()
        for name in (
            f"foreign-{date.today()}.jsonl",
            f"{self.host}-{date.today() - timedelta(days=7)}.jsonl",
        ):
            (self.old / "hosts" / name).write_bytes(b'{"ts":4}\n')
        self.run_tool("--verify", success=False)
        self.assertEqual(self.b.read_bytes(), previous)
        self.run_tool("--apply")
        self.run_tool("--verify")
        self.run_tool("--apply")
        self.assertEqual(self.b.read_bytes(), b'{"ts":1}\n' + previous)
        self.assertEqual(list((self.new / "hosts").iterdir()), [self.b])
        self.assertEqual(
            [p.read_bytes() for p in self.new.glob("pre-merge-*/*.jsonl")], [previous]
        )

    def test_partial_malformed_and_locked_stores_are_left_alone(self):
        self.b.write_bytes(b'{"ts":2}\n')
        for bad in [b'{"ts":1}', b"not JSON\n", b"[]\n", b'{"ts":NaN}\n']:
            self.a.write_bytes(bad)
            self.run_tool("--apply", success=False)
        self.a.write_bytes(b'{"ts":1}\n')
        with (self.new / ".state.lock").open("ab") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.run_tool("--apply", success=False)
        self.assertEqual(self.b.read_bytes(), b'{"ts":2}\n')
        self.assertFalse(list(self.new.glob("pre-merge-*")))

    def test_read_only_verification_rejects_an_unrelated_marker_or_symlink(self):
        self.a.write_bytes(b'{"ts":1}\n')
        marker = self.new / "migration-complete.json"
        marker.write_text(
            json.dumps({"protocol": 1, "old": str(self.home), "new": str(self.new)})
        )
        self.run_tool("--verify", success=False)
        marker.unlink()
        self.b.symlink_to(self.a)
        self.run_tool("--verify", success=False)
