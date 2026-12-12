#!/usr/bin/env python3
"""Prove the rc-troll hooks fire from real Claude Code and real Codex runs.

Run this optional interactive probe with access to both clients. Review the
marketplace commands in the disposable Codex home before the check begins.

Usage: python3 tests/live-probe.py
"""

from __future__ import annotations

import argparse
import json

import subprocess
import sys
import tempfile
import time
from pathlib import Path

from probe_home import environment, prepare

MAX_RECORD_BYTES = 4096


def run_claude(root: Path, events: str) -> int:
    env = environment(root)
    env["RC_TROLL_DIR"] = events
    env["CLAUDE_CONFIG_DIR"] = str(root / ".claude")
    print("starting a real claude session...")
    proc = subprocess.Popen(
        ["claude", "-p", "Reply with the single word ok.", "--output-format", "text"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = proc.communicate(timeout=240)
    print(f"  claude exit={proc.returncode} out={out.strip()[:60]!r}")
    if err.strip():
        print(f"  claude stderr: {err.strip().splitlines()[-1][:120]}")
    return proc.pid


def run_codex(root: Path, events: str) -> None:
    env = environment(root)
    env["RC_TROLL_DIR"] = events
    env["CODEX_HOME"] = str(root / ".codex")
    print("starting a real codex session...")
    proc = subprocess.Popen(
        [
            "codex",
            "exec",
            "--skip-git-repo-check",
            "Run this shell command: echo ok    Then reply with the single word ok.",
        ],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    out, err = proc.communicate(timeout=240)
    print(f"  codex exit={proc.returncode} out={out.strip()[:60]!r}")
    if proc.returncode != 0:
        tail = [line for line in err.strip().splitlines() if line.strip()][-6:]
        print("  codex stderr (last lines):")
        for line in tail:
            print(f"    {line[:160]}")


def load_records(events: str) -> list[dict]:
    records = []
    for path in sorted(Path(events, "hosts").glob("*.jsonl")):
        for line in path.read_text().splitlines():
            if line.strip():
                records.append(json.loads(line))
    return records


def check(records: list[dict], pid_sink: list[int]) -> list[str]:
    failures: list[str] = []

    for agent in ("claude", "codex"):
        mine = [r for r in records if r["agent"] == agent]
        if not mine:
            failures.append(f"{agent}: no records at all")
            continue
        events = [r["event"] for r in mine]
        print(f"  {agent}: {len(mine)} records, events={events}")
        for required in ("SessionStart", "UserPromptSubmit", "Stop", "SessionEnd"):
            if required not in events:
                failures.append(f"{agent}: missing {required}")
        for record in mine:
            if not record.get("session"):
                failures.append(
                    f"{agent}: record without session_id: {record['event']}"
                )
            if not record.get("cwd"):
                failures.append(f"{agent}: record without cwd: {record['event']}")
            encoded = json.dumps(record).encode()
            if len(encoded) > MAX_RECORD_BYTES:
                failures.append(f"{agent}: record over {MAX_RECORD_BYTES} bytes")
            if record["agent_pid"] <= 0:
                failures.append(f"{agent}: bad agent_pid on {record['event']}")

        stop = [r for r in mine if r["event"] == "Stop"]
        if stop and not stop[-1].get("turn"):
            failures.append(f"{agent}: Stop without a turn id")

        first = mine[0]
        if first["event"] == "SessionStart" and not first.get("agent_start"):
            failures.append(f"{agent}: SessionStart without agent_start")

    # The hook's parent must be the agent process this probe started.
    observed = {r["agent_pid"] for r in records if r["agent"] == "claude"}
    if pid_sink and observed:
        print(
            f"  claude pid: probe spawned {pid_sink[0]}, hook recorded {sorted(observed)}"
        )
        if pid_sink[0] not in observed:
            failures.append(
                f"hook's PPID ({sorted(observed)}) is not the claude process "
                f"the probe started ({pid_sink[0]}); liveness tracking would be wrong"
            )

    codex_models = {r.get("model") for r in records if r["agent"] == "codex"}
    if codex_models == {None}:
        failures.append("codex: no record carried a model, expected one on every event")

    # The run-status half of the feature depends on tool events. The codex prompt
    # deliberately runs a shell command so those hooks are exercised for real.
    #
    # Codex sends no duration_ms, so the check is that both ends of the tool call
    # arrive and that a duration is derivable from their timestamps. Claude Code
    # does send duration_ms, but its tool events are covered by the standalone
    # payload capture, not here: a nested claude -p will not reliably run a tool.
    codex = [r for r in records if r["agent"] == "codex"]
    pre = [r for r in codex if r["event"] == "PreToolUse"]
    post = [r for r in codex if r["event"] == "PostToolUse"]
    if not pre:
        failures.append(
            "codex: no PreToolUse, so running-tool status would have nothing to show"
        )
    if not post:
        failures.append("codex: no PostToolUse")
    else:
        if not post[-1].get("tool"):
            failures.append("codex: PostToolUse without a tool name")
        if pre and post[-1]["ts"] < pre[-1]["ts"]:
            failures.append("codex: PostToolUse timestamp precedes PreToolUse")
        print(
            f"  codex dur_ms from payload: {post[-1].get('dur_ms')!r} "
            f"(None is expected; derive from timestamps instead)"
        )
    return failures


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.parse_args()

    root = Path(tempfile.mkdtemp(prefix="rc-troll-e2e-"))
    prepare(root)
    events = str(root / "events")

    started = time.time()
    claude_pid = run_claude(root, events)
    run_codex(root, events)

    records = load_records(events)
    print(f"\n{len(records)} records in {time.time() - started:.0f}s\n")

    failures = check(records, [claude_pid])
    print()

    if failures:
        print("\nFAIL")
        for item in failures:
            print(f"  - {item}")
        print(f"\nrecords kept at {events}")
        return 1

    print("PASS. Both agents recorded events through their marketplace plugins.")
    print(f"records at {events}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
