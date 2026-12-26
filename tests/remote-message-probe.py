#!/usr/bin/env python3
"""Let real agents ask sessions on another machine that the server reaches only by ssh.

Run after `cargo build --bin rc-troll`, with Claude Code and Codex installed. Pi is optional:

    python3 tests/remote-message-probe.py target/debug/rc-troll [CASE ...]

The other machine is a second private home with its own tmux server and its own console
server. A stand-in for ssh runs each command there, so nothing leaves this computer.
"""

import importlib.util
import shutil
import signal
import sys
import time
import traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "message_probe", Path(__file__).with_name("message-probe.py")
)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)
ANSWER, FULL, LIMITED, QUESTION, until = (
    probe.ANSWER,
    probe.FULL,
    probe.LIMITED,
    probe.QUESTION,
    probe.until,
)
HOST = "devbox"


class Machine(probe.Rig):
    """The machine of the server. `other` is the machine behind the stand-in for ssh."""

    def __init__(self, binary, other):
        self.other, self.cut = other, other.root / "the line is cut"
        super().__init__(binary)

    def switch(self, on):
        super().switch(on)
        with self.config.open("a") as config:
            config.write(f'[[remote]]\nname="{HOST}"\nssh="{HOST}"\n')
        words = " ".join(f"{key}='{value}'" for key, value in self.other.env.items())
        ssh = self.root / "bin/ssh"
        ssh.write_text(
            "#!/bin/sh\nfor command do :; done\n"
            f"[ -e '{self.cut}' ] && exit 255\n"
            f"cd '{self.other.home}' && exec env -i {words} /bin/sh -c \"$command\"\n"
        )
        ssh.chmod(0o755)


class Far:
    """An agent of the other machine, as the server of this machine sees it."""

    def __init__(self, near, agent):
        self.near, self.agent = near, agent
        self.address = f"{HOST}/{agent.session}"
        until("the far conversation", lambda: (self.row() or {}).get("hasTranscript"))

    def row(self):
        rows = self.near.call("/api/state")[1]["sessions"]
        mine = (HOST, self.agent.session)
        return next((row for row in rows if (row["host"], row["id"]) == mine), None)

    def messages(self):
        path = f"/api/state?session={self.agent.session}&host={HOST}"
        return self.near.call(path)[1]["selected"]["messages"]

    def held(self):
        path = f"/api/sessions/{self.agent.session}/held"
        return self.near.call(f"{path}?host={HOST}")[1]["held"]

    def decide(self, action):
        card = until("the card", self.held)[0]
        body = {
            "task": card["task"],
            "receiverMode": card["receiverMode"],
            "action": action,
            "expectedHost": HOST,
        }
        path = f"/api/sessions/{self.agent.session}/held"
        status, reply = self.near.call(path, body)
        assert status == 200, reply

    def read(self, words):
        return any(words in turn.said for turn in self.agent.model.turns)


def own_row(agent):
    """Both machines have panes with the same numbers."""
    rows = agent.rig.call("/api/state")[1]["sessions"]
    mine = ("Local", agent.pane)
    return next((row for row in rows if (row["host"], row["paneId"]) == mine), None)


def pair(near, case, asker, helper, rights=FULL):
    with ThreadPoolExecutor() as pool:
        first = pool.submit(near.agent, asker, f"{case} asker", rights)
        second = pool.submit(near.other.agent, helper, f"{case} helper")
        asker, helper = first.result(), Far(near, second.result())
    helper.agent.on[QUESTION] = lambda turn: ANSWER
    asker.on["Ask the helper"] = probe.asking(helper.address, QUESTION)
    return asker, helper


def answer(near, result):
    done = near.run("task", probe.sent(result), "--wait")
    assert done.stdout.startswith("done\n") and ANSWER in done.stdout, done


def one_answer(asker_kind, helper_kind):
    def check(near):
        case = f"{asker_kind} to {helper_kind}"
        asker, helper = pair(near, case, asker_kind, helper_kind)
        asker.say("Ask the helper")
        asker.heard(f"done\n\n{ANSWER}")
        shown = next(m for m in helper.messages() if m.get("from"))
        assert shown["text"] == QUESTION, shown
        assert shown["from"]["title"] == asker.row()["title"], shown

    return check


def held_until_the_user_decides(asker_kind, helper_kind):
    def check(near):
        case = f"held {asker_kind} to {helper_kind}"
        asker, helper = pair(near, case, asker_kind, helper_kind, LIMITED)
        first = asker.ask(helper)
        assert " held\n" in first.stdout, first
        until("the mark in the list", lambda: helper.row().get("held"))
        assert not helper.read(QUESTION), "it went out without a press"
        helper.decide("release")
        address = first.stdout.split()[0]
        done = near.run("task", address, "--wait")
        assert done.stdout.startswith("done\n") and ANSWER in done.stdout, done
        assert " held\n" in asker.ask(helper, "Never read").stdout
        helper.decide("drop")
        time.sleep(1)
        assert not helper.held() and not helper.read("Never read"), helper.held()

    return check


def a_busy_session_is_left_alone(near):
    asker, helper = pair(near, "busy", "claude", "claude")
    seen = near.other.root / "the work is seen"
    helper.agent.on["Work"] = lambda turn: (
        "Finished."
        if turn.results
        else probe.Shell(f"until [ -e '{seen}' ]; do sleep 0.2; done")
    )
    helper.agent.say("Work")
    until("the helper works", lambda: helper.row()["status"] == "busy")
    refused = asker.ask(helper, QUESTION, "--no-queue")
    assert refused.stderr.startswith("error busy:"), refused
    seen.touch()
    until("the end of the work", lambda: helper.row()["status"] != "busy")
    assert not helper.read(QUESTION), "it arrived"


def a_closed_session_gives_no_answer(near):
    asker, helper = pair(near, "closed", "claude", "codex")
    helper.agent.on[QUESTION] = lambda turn: probe.Shell("sleep 30")
    address = probe.sent(asker.ask(helper))
    helper.agent.got(QUESTION)
    near.other.tmux("kill-pane", "-t", helper.agent.pane)
    done = near.run("task", address, "--wait")
    assert done.stdout.startswith("failed (closed)\n"), done


def a_cut_line_loses_no_answer(near):
    """The answer comes while the server cannot reach the other machine."""
    asker, helper = pair(near, "cut", "claude", "codex")
    helper.agent.on[QUESTION] = lambda turn: (
        ANSWER if turn.results else probe.Shell("sleep 5")
    )
    first = asker.ask(helper)
    helper.agent.got(QUESTION)
    near.cut.touch()
    try:
        gone = "error offline:"
        until("no way there", lambda: asker.ask(helper).stderr.startswith(gone))
        helper.agent.said(ANSWER)
    finally:
        near.cut.unlink()
    answer(near, first)


def a_queued_message_outlives_the_server(near):
    """A new server has no line to the other machine yet."""
    asker, helper = pair(near, "restart", "claude", "codex")
    draft = "Keep this draft"
    helper.agent.type(draft)
    first = asker.ask(helper)
    assert " queued\n" in first.stdout, first
    near.server.terminate()
    near.server.wait(10)
    near.start_server()
    time.sleep(7)
    assert not helper.read(QUESTION) and draft in helper.agent.screen()
    helper.agent.key("Enter")
    done = near.run("task", first.stdout.split()[0], "--wait")
    assert done.stdout.startswith("done\n") and ANSWER in done.stdout, done


def a_queued_message_waits_for_the_line(restarts):
    def check(near):
        asker, helper = pair(near, f"line {restarts}", "claude", "codex")
        draft = "Keep this draft"
        helper.agent.type(draft)
        address = asker.ask(helper).stdout.split()[0]
        near.cut.touch()
        try:
            if restarts:
                near.server.terminate()
                near.server.wait(10)
                near.start_server()
            else:
                gone = "error offline:"
                until("no way there", lambda: asker.ask(helper).stderr.startswith(gone))
            helper.agent.key("Enter")
            # The queue looks every five seconds.
            time.sleep(12)
            state = near.run("task", address).stdout
            assert state.startswith("queued"), state
        finally:
            near.cut.unlink()
        done = near.run("task", address, "--wait")
        assert done.stdout.startswith("done\n") and ANSWER in done.stdout, done
        arrived = [m for m in helper.messages() if m.get("from")]
        assert len(arrived) == 1, arrived

    return check


CASES = {
    "claude-to-codex": one_answer("claude", "codex"),
    "codex-to-claude": one_answer("codex", "claude"),
    "held-claude-to-codex": held_until_the_user_decides("claude", "codex"),
    "held-codex-to-claude": held_until_the_user_decides("codex", "claude"),
    "claude-to-pi": one_answer("claude", "pi"),
    "pi-to-codex": one_answer("pi", "codex"),
    "held-claude-to-pi": held_until_the_user_decides("claude", "pi"),
    "busy": a_busy_session_is_left_alone,
    "closed": a_closed_session_gives_no_answer,
    "restart": a_queued_message_outlives_the_server,
    "cut": a_cut_line_loses_no_answer,
    "cut-queued": a_queued_message_waits_for_the_line(restarts=False),
    "cut-restart": a_queued_message_waits_for_the_line(restarts=True),
}
# These change the server or the line for all the others, so they run at the end.
ALONE = ("restart", "cut", "cut-queued", "cut-restart")


def run(near, name):
    started = time.time()
    try:
        CASES[name](near)
        print(f"ok    {name} ({time.time() - started:.0f} s)", flush=True)
    except Exception as error:  # noqa: BLE001 - the other cases still tell something
        line = traceback.extract_tb(error.__traceback__)[-1]
        print(f"FAIL  {name}: {type(error).__name__}: {error}\nat: {line}", flush=True)
        return True


def main():
    names = sys.argv[2:] or list(CASES)
    unknown = [name for name in names if name not in CASES]
    if unknown:
        sys.exit(f"no such case: {', '.join(unknown)}")
    if not shutil.which("pi"):
        print("skip  the cases of Pi: it is not installed", flush=True)
        names = [name for name in names if "pi" not in name.split("-")]
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    probe.Agent.row = own_row
    binary = Path(sys.argv[1]).resolve()
    other = probe.Rig(binary)
    try:
        near = Machine(binary, other)
        try:
            with ThreadPoolExecutor(max_workers=3) as pool:
                together = [name for name in names if name not in ALONE]
                failed = list(pool.map(lambda name: run(near, name), together))
            failed += [run(near, name) for name in names if name in ALONE]
        finally:
            near.close()
    finally:
        other.close()
    return any(failed)


if __name__ == "__main__":
    sys.exit(main())
