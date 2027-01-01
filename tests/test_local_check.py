"""scripts/local-check.sh: run a check before a push, then post its status.

Each case builds a throwaway repository and puts a fake `gh` first on PATH.
The fake records its arguments, so a case reads exactly what would reach
GitHub. LOCAL_CHECK_FOREGROUND makes the poster run before the script exits.
"""

import os
import subprocess
import tempfile
import textwrap
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "local-check.sh"
REMOTE = "git@github.com:someone/project.git"


def base_env():
    """The environment without GIT_* variables, which a git hook sets."""
    return {
        name: value for name, value in os.environ.items() if not name.startswith("GIT_")
    }


class LocalCheck(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        root = Path(self.temp.name)
        self.repo = root / "repo"
        self.repo.mkdir()
        self.calls = root / "gh-calls.txt"
        bin_dir = root / "bin"
        bin_dir.mkdir()
        fake = bin_dir / "gh"
        fake.write_text(
            textwrap.dedent(
                f"""\
                #!/bin/bash
                printf '%s\\n' "$*" >> {self.calls}
                exit 0
                """
            )
        )
        fake.chmod(0o755)
        self.path = f"{bin_dir}:{os.environ['PATH']}"
        self.git("init", "-q")
        self.git(
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "one",
        )
        self.head = self.git("rev-parse", "HEAD").strip()

    def tearDown(self):
        self.temp.cleanup()

    def git(self, *args):
        # A pre-push hook runs this suite with GIT_DIR and friends set for the
        # real repository, and the user's config may sign commits or run hooks.
        isolated = ["-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"]
        return subprocess.run(
            ["git", *isolated, *args],
            cwd=self.repo,
            env=base_env(),
            check=True,
            capture_output=True,
            text=True,
        ).stdout

    def run_check(
        self, *command, to_ref=None, remote=REMOTE, foreground=True, hook_env=None
    ):
        env = {
            **base_env(),
            **(hook_env or {}),
            "PATH": self.path,
            "PRE_COMMIT_TO_REF": to_ref or self.head,
            "PRE_COMMIT_REMOTE_URL": remote,
            "LOCAL_CHECK_FOREGROUND": "1" if foreground else "0",
            "LOCAL_CHECK_WAIT_SECONDS": "2",
        }
        return subprocess.run(
            ["bash", str(SCRIPT), "macos-local", *command],
            cwd=self.repo,
            env=env,
            capture_output=True,
            text=True,
        )

    def test_a_check_that_runs_git_elsewhere_leaves_this_repository_alone(self):
        # Git hands a hook GIT_DIR for the pushed repository. A test that builds
        # a scratch repository must not reach this one through it.
        scratch = Path(self.temp.name) / "scratch"
        result = self.run_check(
            "bash",
            "-c",
            f"mkdir {scratch} && cd {scratch} && git init -q && git config user.name leaked",
            hook_env={"GIT_DIR": str(self.repo / ".git")},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        config = (self.repo / ".git" / "config").read_text()
        self.assertNotIn("leaked", config)
        self.assertNotIn("bare = true", config)
        self.assertIn("leaked", (scratch / ".git" / "config").read_text())

    def posted(self):
        if not self.calls.exists():
            return []
        return [
            line for line in self.calls.read_text().splitlines() if "/statuses/" in line
        ]

    def test_a_passing_check_on_a_clean_tree_posts_success_for_the_pushed_commit(self):
        result = self.run_check("true")
        self.assertEqual(result.returncode, 0, result.stderr)
        posted = self.posted()
        self.assertEqual(len(posted), 1, posted)
        self.assertIn(f"repos/someone/project/statuses/{self.head}", posted[0])
        self.assertIn("state=success", posted[0])
        self.assertIn("context=macos-local", posted[0])

    def test_a_failing_check_blocks_the_push_and_posts_nothing(self):
        result = self.run_check("false")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.posted(), [])

    def test_uncommitted_changes_run_the_check_but_post_nothing(self):
        (self.repo / "file.txt").write_text("edit\n")
        self.git("add", "file.txt")
        result = self.run_check("true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.posted(), [])
        self.assertIn("not posted", result.stderr)

    def test_an_untracked_file_posts_nothing_because_the_commit_lacks_it(self):
        (self.repo / "forgotten.rs").write_text("pub fn used() {}\n")
        result = self.run_check("true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.posted(), [])
        self.assertIn("not posted", result.stderr)

    def test_an_ignored_file_does_not_stop_the_status(self):
        (self.repo / ".git" / "info" / "exclude").write_text("build/\n")
        (self.repo / "build").mkdir()
        (self.repo / "build" / "output").write_text("x\n")
        result = self.run_check("true")
        self.assertEqual(len(self.posted()), 1, result.stderr)

    def test_a_push_of_another_commit_than_head_posts_nothing(self):
        result = self.run_check("true", to_ref="0" * 40)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.posted(), [])

    def test_a_remote_outside_github_posts_nothing(self):
        result = self.run_check("true", remote="../elsewhere.git")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.posted(), [])

    def test_an_https_remote_names_the_same_repository(self):
        result = self.run_check("true", remote="https://github.com/someone/project")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("repos/someone/project/statuses/", self.posted()[0])

    def test_a_real_push_posts_from_a_detached_poster(self):
        result = self.run_check("true", foreground=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        for _ in range(50):
            if self.posted():
                break
            time.sleep(0.1)
        self.assertEqual(len(self.posted()), 1)
        self.assertIn("description=Passed before push: true", self.posted()[0])


if __name__ == "__main__":
    unittest.main()
