"""Run optional live probes in a disposable home using the installed marketplace."""

import json
import os
from pathlib import Path
import subprocess
import sys

REPO = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get("RC_TROLL_TEST_BINARY", REPO / "target/debug/rc-troll"))


def environment(root: Path) -> dict[str, str]:
    env = dict(
        os.environ,
        HOME=str(root),
        CODEX_HOME=str(root / ".codex"),
        CLAUDE_CONFIG_DIR=str(root / ".claude"),
        RC_TROLL_DIR=str(root / "events"),
    )
    env.pop("CLAUDECODE", None)
    return env


def prepare(root: Path, agents=("claude", "codex")) -> dict[str, str]:
    env = environment(root)
    for name in (".claude", ".codex", "events", "workspace"):
        (root / name).mkdir(exist_ok=True)
    auth = Path.home() / ".codex/auth.json"
    if "codex" in agents and auth.is_file():
        (root / ".codex/auth.json").symlink_to(auth)

    def status(*args):
        return json.loads(
            subprocess.check_output(
                [BINARY, "setup", "--json", *args], cwd=root, env=env, timeout=120
            )
        )

    for agent in agents:
        result = status("--component", agent, "--apply")
        row = result[agent]["profiles"][0]
        if not (row.get("current") and row["enabled"]):
            raise RuntimeError(f"{agent} marketplace install failed")
        if agent == "codex" and row.get("reviewed") != 10:
            if not sys.stdin.isatty():
                raise RuntimeError(
                    "Run this probe interactively for Codex hook review."
                )
            print(
                "Review remote-come-troll@rc-troll in /hooks, then exit the disposable Codex session.",
                flush=True,
            )
            subprocess.run(["codex"], cwd=root / "workspace", env=env, check=True)
            if status()["codex"]["profiles"][0].get("reviewed") != 10:
                raise RuntimeError("The new Codex hooks still need review.")
    return env
