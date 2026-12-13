#!/usr/bin/env python3
"""Check the Homebrew cask printed for a release."""

from pathlib import Path
import subprocess
import unittest

REPO = Path(__file__).resolve().parents[1]
SCRIPT = REPO / "scripts/homebrew-cask.sh"
SHA = "0" * 64


class HomebrewCaskTests(unittest.TestCase):
    def cask(self, *arguments):
        return subprocess.run(
            ["sh", str(SCRIPT), *arguments],
            capture_output=True,
            text=True,
        )

    def test_writes_the_cask_for_the_universal_dmg(self):
        result = self.cask("1.2.3", SHA)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('version "1.2.3"', result.stdout)
        self.assertIn(f'sha256 "{SHA}"', result.stdout)
        self.assertIn(
            "/v#{version}/remote-come-troll-#{version}-macos-universal.dmg",
            result.stdout,
        )
        self.assertIn('app "Remote Come Troll.app"', result.stdout)
        self.assertIn("Contents/Helpers/rc-troll-deploy", result.stdout)
        self.assertIn("depends_on macos: :sonoma", result.stdout)
        self.assertIn('"~/.local/state/rc-troll"', result.stdout)

    def test_uses_a_given_url(self):
        result = self.cask("1.2.3", SHA, "file:///tmp/Remote.dmg")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('url "file:///tmp/Remote.dmg"', result.stdout)

    def test_needs_a_version_and_a_checksum(self):
        result = self.cask("1.2.3")
        self.assertEqual(result.returncode, 2)
        self.assertIn("usage:", result.stderr)


if __name__ == "__main__":
    unittest.main()
