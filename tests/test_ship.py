"""scripts/ship.sh and scripts/bump-version.sh, without GitHub, signing or a build.

Each case uses a throwaway repository with a local bare remote. A fake `gh`
records its arguments and answers from files, so a case reads what would reach
GitHub. No case gets as far as a real build or a real tap.
"""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parent.parent
REQUIRED = "quality\nphone"
GH = """#!/bin/bash
printf '%s\\n' "$*" >> "$FAKE/calls"
case "$1 $2" in
    "api "*) printf '%s\\n' "$REQUIRED" ;;
    "pr list") cat "$FAKE/open" 2>/dev/null || true ;;
    "pr checks") cat "$FAKE/checks" ;;
    "release view") [ -f "$FAKE/published" ] ;;
    "release download") exit 7 ;;
esac
"""


class Ship(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        root = Path(self.temp.name)
        self.repo, self.fake = root / "repo", root / "fake"
        self.fake.mkdir()
        (self.fake / "gh").write_text(GH)
        (self.fake / "gh").chmod(0o755)
        # A cargo that does nothing: these trees have no crates to resolve.
        (self.fake / "cargo").write_text("#!/bin/bash\n")
        (self.fake / "cargo").chmod(0o755)
        self.env = {
            name: value
            for name, value in os.environ.items()
            if not name.startswith("GIT_") and name != "CODESIGN_IDENTITY"
        }
        self.env.update(
            PATH=f"{self.fake}:{os.environ['PATH']}",
            FAKE=str(self.fake),
            REQUIRED=REQUIRED,
            SHIP_CHECK_ROUNDS="2",
            SHIP_CHECK_PAUSE="0",
            GIT_CONFIG_GLOBAL="/dev/null",
            GIT_AUTHOR_NAME="t",
            GIT_AUTHOR_EMAIL="t@t",
            GIT_COMMITTER_NAME="t",
            GIT_COMMITTER_EMAIL="t@t",
        )
        self.write_source()
        self.git("init", "-q", "-b", "main")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "one")
        subprocess.run(
            ["git", "clone", "-q", "--bare", str(self.repo), str(root / "origin.git")],
            env=self.env,
            check=True,
        )
        self.git("remote", "add", "origin", str(root / "origin.git"))

    def tearDown(self):
        self.temp.cleanup()

    def write_source(self):
        shutil.copytree(SOURCE / "scripts", self.repo / "scripts")
        plugin = "plugins/remote-come-troll"
        files = {
            "Cargo.toml": '[workspace.package]\nversion = "1.2.3"\n[dependencies]\n'
            'own = { version = "1.2.3", path = "crates/own" }\n'
            'other = { version = "1.2.3" }\n',
            "crates/own/Cargo.toml": 'kin = { version = "1.2.3", path = "../kin" }\n',
            "apps/phone/pubspec.yaml": "name: phone\nversion: 1.2.3+9\n",
            f"{plugin}/.claude-plugin/plugin.json": '{\n  "version": "1.2.3"\n}\n',
            f"{plugin}/package.json": '{\n  "version": "1.2.3"\n}\n',
            "CHANGELOG.md": "# Changelog\n\n## [Unreleased]\n\n### Fixed\n\n- A bug.\n\n"
            "## [1.2.3] - 2026-01-01\n\n- Old.\n",
        }
        for name, text in files.items():
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)

    def git(self, *args):
        return subprocess.run(
            ["git", *args],
            cwd=self.repo,
            env=self.env,
            check=True,
            capture_output=True,
            text=True,
        ).stdout

    def script(self, name, *args):
        return subprocess.run(
            ["bash", f"scripts/{name}", *args],
            cwd=self.repo,
            env=self.env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
        )

    def calls(self):
        path = self.fake / "calls"
        return path.read_text() if path.exists() else ""

    def remote_tags(self):
        return self.git("ls-remote", "--tags", "origin")

    def read(self, name):
        return (self.repo / name).read_text()

    def test_a_bump_changes_every_version_and_no_third_party_crate(self):
        result = self.script("bump-version.sh", "1.3.0")
        self.assertEqual(result.returncode, 0, result.stderr)
        cargo = self.read("Cargo.toml")
        self.assertIn('\nversion = "1.3.0"\n', cargo)
        self.assertIn('own = { version = "1.3.0"', cargo)
        self.assertIn('other = { version = "1.2.3" }', cargo)
        self.assertIn('version = "1.3.0"', self.read("crates/own/Cargo.toml"))
        self.assertIn("version: 1.3.0+10\n", self.read("apps/phone/pubspec.yaml"))
        for name in (".claude-plugin/plugin.json", "package.json"):
            self.assertIn(
                '"version": "1.3.0"', self.read(f"plugins/remote-come-troll/{name}")
            )
        self.assertRegex(
            self.read("CHANGELOG.md"),
            r"## \[Unreleased\]\n\n## \[1\.3\.0\] - \d{4}-\d\d-\d\d\n\n### Fixed",
        )

    def test_a_bump_without_notes_changes_nothing(self):
        (self.repo / "CHANGELOG.md").write_text(
            "## [Unreleased]\n\n## [1.2.3]\n\n- Old.\n"
        )
        self.assertNotEqual(self.script("bump-version.sh", "1.3.0").returncode, 0)
        self.assertIn('version = "1.2.3"', self.read("Cargo.toml"))

    def test_a_plugin_manifest_left_behind_fails_the_version_check(self):
        path = self.repo / "plugins/remote-come-troll/package.json"
        path.write_text('{\n  "version": "1.2.2"\n}\n')
        result = self.script("check-release.sh")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("package.json", result.stderr)

    def test_an_untracked_file_stops_the_release(self):
        (self.repo / "stray.txt").write_text("x")
        result = self.script("ship.sh", "1.3.0", "--yes")
        self.assertIn("uncommitted or untracked", result.stderr)
        self.assertEqual(self.calls(), "")

    def test_an_older_version_is_refused(self):
        result = self.script("ship.sh", "1.2.2", "--yes")
        self.assertIn("older than 1.2.3", result.stderr)
        self.assertEqual(self.remote_tags(), "")

    def test_a_check_that_is_not_registered_yet_does_not_count_as_passed(self):
        (self.fake / "open").write_text("7\n")
        (self.fake / "checks").write_text("pass quality\n")
        result = self.script("ship.sh", "1.3.0", "--yes")
        self.assertIn("did not finish on pull request #7: phone", result.stderr)
        self.assertNotIn("pr merge", self.calls())

    def test_a_failed_check_stops_before_the_merge(self):
        (self.fake / "open").write_text("7\n")
        (self.fake / "checks").write_text("pass quality\nfail phone\n")
        result = self.script("ship.sh", "1.3.0", "--yes")
        self.assertIn("phone failed on pull request #7", result.stderr)
        self.assertNotIn("pr merge", self.calls())

    def test_a_new_release_opens_a_pull_request_from_main(self):
        self.git("switch", "-q", "-c", "elsewhere")
        (self.fake / "checks").write_text("fail quality\n")
        result = self.script("ship.sh", "1.3.0", "--yes")
        self.assertIn("pr create", self.calls(), result.stdout + result.stderr)
        pushed = self.git("show", "origin/chore/release-1.3.0:Cargo.toml")
        self.assertIn('version = "1.3.0"', pushed)
        self.assertEqual(self.git("branch", "--show-current").strip(), "elsewhere")
        self.assertEqual(self.git("status", "--porcelain"), "")

    def test_it_does_not_tag_without_an_answer(self):
        result = self.script("ship.sh", "1.2.3")
        self.assertIn("Pass --yes", result.stderr)
        self.assertEqual(self.remote_tags(), "")
        self.assertNotIn("release create", self.calls())

    def test_the_tag_names_the_release_commit_after_main_moved_on(self):
        release = self.git("rev-parse", "HEAD").strip()
        (self.repo / "later.txt").write_text("x")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "two")
        self.git("push", "-q", "origin", "main")
        (self.fake / "published").touch()
        self.script("ship.sh", "1.2.3", "--yes")
        self.assertEqual(self.git("rev-parse", "v1.2.3^{commit}").strip(), release)
        self.assertIn("refs/tags/v1.2.3", self.remote_tags())

    def test_a_published_version_is_not_built_or_uploaded_again(self):
        self.git("tag", "-a", "v1.2.3", "-m", "x")
        self.git("push", "-q", "origin", "v1.2.3")
        (self.fake / "published").touch()
        result = self.script("ship.sh", "1.2.3", "--yes")
        self.assertIn("release download", self.calls())
        self.assertNotIn("release create", self.calls())
        self.assertNotIn("== Build", result.stdout)
        self.assertNotIn("== Tag", result.stdout)

    @unittest.skipUnless(sys.platform == "darwin", "lipo is a macOS tool")
    def test_only_a_program_for_both_processors_is_universal(self):
        source = self.fake / "main.c"
        source.write_text("int main(void) { return 0; }\n")
        lines = (SOURCE / "scripts/ship.sh").read_text().splitlines()
        check = next(line for line in lines if line.startswith("is_universal()"))

        def universal(*processors):
            program = self.fake / "-".join(processors)
            flags = [flag for name in processors for flag in ("-arch", name)]
            subprocess.run(["cc", *flags, source, "-o", program], check=True)
            command = ["bash", "-c", f'{check}\nis_universal "$1"', "check", program]
            return subprocess.run(command, capture_output=True).returncode == 0

        self.assertTrue(universal("arm64", "x86_64"))
        self.assertFalse(universal("arm64"))
        self.assertFalse(universal("x86_64"))


if __name__ == "__main__":
    unittest.main()
