#!/usr/bin/env python3
"""Check the bytes the hook appends: the record shape, the day file, and the ps fields."""

from datetime import datetime
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
from zoneinfo import ZoneInfo

HOOK = Path(
    os.environ.get(
        "RC_TROLL_TEST_BINARY",
        Path(__file__).resolve().parents[1] / "target/debug/rc-troll",
    )
)
KEYS = [
    "v",
    "ts",
    "agent",
    "agent_pid",
    "agent_start",
    "term",
    "tmux",
    "tmux_socket",
    "tty",
    "event",
    "source",
    "agent_id",
    "session",
    "cwd",
    "turn",
    "model",
    "title",
    "tool",
    "dur_ms",
    "message",
]


class HookRecordTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="rc-troll-hook-record-")
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.events = self.directory / "events"
        self.environment = os.environ.copy()
        self.environment.pop("CLAUDE_CONFIG_DIR", None)
        self.environment.update(
            HOME=str(self.directory),
            CODEX_HOME=str(self.directory / "codex"),
            RC_TROLL_DIR=str(self.events),
            AGENT_HOOK_AGENT_PID=str(os.getpid()),
        )

    def answer(self, raw, agent="claude"):
        result = subprocess.run(
            [str(HOOK), "hook", agent],
            input=raw,
            capture_output=True,
            env=self.environment,
            timeout=3,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def hook(self, raw, agent="claude"):
        self.assertEqual(self.answer(raw, agent), b"{}\n")

    def agent(self, terminal=None):
        """A process in the place of the agent. A person sees it only in a terminal."""
        setup = (lambda: os.login_tty(terminal)) if terminal else os.setsid
        agent = subprocess.Popen(["sleep", "30"], preexec_fn=setup)
        self.addCleanup(agent.wait)
        self.addCleanup(agent.kill)
        return str(agent.pid)

    def event(self, kind="PreToolUse", agent="claude", **fields):
        payload = {"hook_event_name": kind, "session_id": "s1", "cwd": "/probe"}
        payload.update(fields)
        self.hook(json.dumps(payload, ensure_ascii=False).encode(), agent)

    def files(self):
        return sorted((self.events / "hosts").glob("*.jsonl"))

    def lines(self):
        return [
            line for path in self.files() for line in path.read_bytes().splitlines()
        ]

    def records(self):
        return [json.loads(line) for line in self.lines()]

    def test_record_keeps_its_fields(self):
        before = int(time.time())
        self.event(tool_name="Bash", prompt_id="t1")
        after = int(time.time())
        [record] = self.records()
        self.assertCountEqual(record, KEYS)
        self.assertIsInstance(record["ts"], int)
        self.assertTrue(before <= record["ts"] <= after)
        self.assertEqual(record["event"], "PreToolUse")
        self.assertEqual(record["turn"], "t1")
        self.assertEqual(record["tool"], "Bash")

    def test_a_trip_to_an_earlier_time_zone_stays_in_the_newest_day_file(self):
        # These two zones never share a date. Positions order by file name, so an event in an
        # older file would look older than the session already is.
        for zone in ["Pacific/Kiritimati", "Etc/GMT+12"]:
            self.environment["TZ"] = zone
            self.event()
        [path] = self.files()
        self.assertEqual(len(path.read_bytes().splitlines()), 2)
        day = datetime.now(ZoneInfo("Pacific/Kiritimati")).date()
        self.assertTrue(path.name.endswith(f"-{day}.jsonl"), path.name)

    def test_a_line_cut_by_a_crash_does_not_take_the_next_event(self):
        self.event()
        [path] = self.files()
        with path.open("ab") as log:
            log.write(b'{"v":1,"ts"')
        self.event(tool_name="Bash")
        lines = self.lines()
        self.assertEqual(len(lines), 3)
        self.assertEqual(json.loads(lines[2])["tool"], "Bash")

    def test_only_a_new_session_in_a_pane_reads_the_note_while_the_switch_is_on(self):
        config = self.directory / ".config/remote-come-troll/config.toml"
        config.parent.mkdir(parents=True)
        ends = os.openpty()
        for end in ends:
            self.addCleanup(os.close, end)
        seen, headless = self.agent(ends[1]), self.agent()
        start = {"hook_event_name": "SessionStart"}
        for switch, given, pane, agent, reads in [
            ("true", start, "%1", seen, True),
            ("false", start, "%1", seen, False),
            ("true", {"hook_event_name": "UserPromptSubmit"}, "%1", seen, False),
            ("true", {**start, "agent_id": "a1"}, "%1", seen, False),
            # The web console shows neither of these, so they cannot ask.
            ("true", start, "", seen, False),
            ("true", start, "%1", headless, False),
        ]:
            with self.subTest(switch=switch, given=given, pane=pane, agent=agent):
                config.write_text(f"version=1\n[agent_messages]\nenabled={switch}\n")
                self.environment.update(TMUX_PANE=pane, AGENT_HOOK_AGENT_PID=agent)
                raw = json.dumps({"session_id": "s1", **given}).encode()
                reply = json.loads(self.answer(raw)).get("hookSpecificOutput", {})
                self.assertEqual(
                    "ask-another-agent" in reply.get("additionalContext", ""), reads
                )
                self.assertEqual(
                    reply.get("hookEventName", "SessionStart"), "SessionStart"
                )

    def test_the_transcript_names_the_client_for_every_event(self):
        """Both clients send Interrupt. A Claude session taken for Codex leaves the list."""
        claude = "/probe/.claude/projects/-work/s1.jsonl"
        codex = "/probe/.codex/sessions/2026/01/02/rollout-2026-01-02T03-04-05-s1.jsonl"
        for path, agent in [(claude, "claude"), (codex, "codex")]:
            for kind in ["Stop", "Interrupt"]:
                with self.subTest(agent=agent, kind=kind):
                    self.event(kind, "auto", transcript_path=path, source="user")
                    self.assertEqual(self.records()[-1]["agent"], agent)

    def test_without_a_transcript_the_plugin_runtime_names_the_client(self):
        for name in ["PLUGIN_ROOT", "CODEX_THREAD_ID"]:
            self.environment.pop(name, None)
        # Codex sets both names, for plugins that were made for Claude Code.
        self.environment["CLAUDE_PLUGIN_ROOT"] = "/probe/plugin"
        self.event("Interrupt", "auto")
        self.environment["PLUGIN_ROOT"] = "/probe/plugin"
        self.event("Interrupt", "auto")
        self.assertEqual([r["agent"] for r in self.records()], ["claude", "codex"])

    def test_a_new_network_name_keeps_the_saved_name(self):
        self.event(kind="Stop")
        [saved] = (self.events / "host-names").iterdir()
        live = os.uname().nodename.removesuffix(".local")
        self.assertEqual(saved.read_text().strip(), live)
        saved.write_text("first-name\n")
        self.event(kind="Stop")
        names = sorted(path.name[:-17] for path in self.files())
        self.assertEqual(names, sorted([live, "first-name"]))
        directory = ["--directory", str(self.events)]
        printed = subprocess.run(
            [str(HOOK), "host-name", *directory], capture_output=True, check=True
        )
        self.assertEqual(printed.stdout, b"first-name\n")
        stream = subprocess.Popen(
            [str(HOOK), "stream", *directory],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )
        try:
            stream.stdin.write(b'{"protocol":1}\n')
            stream.stdin.flush()
            self.assertEqual(json.loads(stream.stdout.readline())["host"], "first-name")
        finally:
            stream.kill()
            stream.communicate()

    def test_day_file_follows_the_local_time_zone(self):
        days = []
        for zone in ["Etc/GMT+12", "Pacific/Kiritimati"]:
            with self.subTest(zone=zone):
                self.environment["TZ"] = zone
                self.event(kind="Stop", session_id=zone)
                record = self.records()[-1]
                expected = datetime.fromtimestamp(record["ts"], ZoneInfo(zone))
                day = expected.strftime("%Y-%m-%d")
                host = os.uname().nodename.removesuffix(".local")
                self.assertIn(
                    self.events / "hosts" / f"{host}-{day}.jsonl", self.files()
                )
                days.append(day)
        self.assertNotEqual(days[0], days[1], "26 hours apart is always two days")

    def test_session_start_records_the_process_start_and_tty(self):
        self.event(kind="SessionStart", source="startup")
        [record] = self.records()
        line = subprocess.run(
            ["ps", "-o", "lstart=,tty=", "-p", str(os.getpid())],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.split()
        self.assertEqual(record["agent_start"], " ".join(line[:-1]))
        tty = None if line[-1] in ("??", "?") else "/dev/" + line[-1]
        self.assertEqual(record["tty"], tty)
        self.assertEqual(record["source"], "startup")
        self.assertCountEqual(record, KEYS)

    def test_tool_input_that_mentions_session_start_skips_ps(self):
        self.event(tool_name="Grep", tool_input={"pattern": "SessionStart"})
        [record] = self.records()
        self.assertIsNone(record["agent_start"])
        self.assertIsNone(record["tty"])

    def test_large_tool_output_still_lands_without_the_output(self):
        self.event(
            kind="PostToolUse",
            tool_name="Read",
            tool_response={"text": "x" * 1_000_000},
        )
        [line] = self.lines()
        self.assertLess(len(line), 4096)
        self.assertEqual(json.loads(line)["event"], "PostToolUse")

    def test_unicode_stays_raw_utf8(self):
        self.event(kind="Stop", last_assistant_message="naïve 🙂\nnext")
        [line] = self.lines()
        self.assertIn("naïve 🙂 next".encode(), line)

    def test_empty_and_malformed_payloads_write_nothing(self):
        for raw in [b"", b"not json", b'{"hook_event_name":']:
            with self.subTest(raw=raw):
                self.hook(raw)
        self.assertEqual(self.lines(), [])

    def test_codex_without_an_index_still_lands(self):
        self.event(kind="Stop", agent="codex", last_assistant_message="done")
        [record] = self.records()
        self.assertEqual(record["agent"], "codex")
        self.assertEqual(record["message"], "done")


if __name__ == "__main__":
    unittest.main()
