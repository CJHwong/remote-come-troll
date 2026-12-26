#!/usr/bin/env python3
"""Let the real Claude Code, Codex and Pi ask each other through the console server.

Run after `cargo build --bin rc-troll`, with the clients installed:

    python3 tests/message-probe.py target/debug/rc-troll [CASE ...]

Without Pi, its cases stay out. A link of a version manager does not work in the temporary
home, so put the folder with the real `pi` first in PATH.

All cases share one temporary home with the bundled plugin, one private tmux server and
one console server. Each agent has its own stand-in model, so the probe needs no account
and sends nothing out. The models run the real `rc-troll` command in the shell tool of
their client, and the checks read what each agent and the console got in the end.
"""

import hashlib
import json
import os
import re
import secrets
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

import stand_ins
from stand_ins import Asks, Breaks, Shell

QUESTION = "Which port does the made-up server use?"
# Pi leaves questions and timers to its extensions.
EXTENSION = """
export default function (pi) {
  pi.registerTool({
    name: "AskUserQuestion",
    label: "Question",
    description: "Ask the user.",
    parameters: { type: "object", properties: { questions: { type: "array" } } },
    async execute(_id, { questions: [{ question, options }] }, _signal, _update, ctx) {
      const choice = await ctx.ui.select(question, options.map(({ label }) => label));
      return { content: [{ type: "text", text: `The user says ${choice}.` }], details: {} };
    },
  });
  pi.registerCommand("wake", {
    handler: async () => {
      const note = { customType: "timer", content: "The timer rings", display: true };
      pi.sendMessage(note, { triggerTurn: true });
    },
  });
}
"""
ANSWER = "Port 4096."
NOTE = "The user lets agent sessions ask each other."
FULL = {
    "claude": ("--permission-mode", "bypassPermissions"),
    "codex": ("-s", "danger-full-access", "-a", "never"),
    # Pi asks for no permission, so it has no other mode.
    "pi": (),
}
LIMITED = {
    "claude": ("--permission-mode", "default"),
    "codex": ("-s", "workspace-write", "-a", "on-request"),
}
# Where the shell of an agent finds its own session.
SENDER = {
    "claude": "CLAUDE_CODE_SESSION_ID",
    "codex": "CODEX_THREAD_ID",
    "pi": "PI_SESSION_ID",
}


def until(what, ready, seconds=40, every=0.25):
    end = time.time() + seconds
    while time.time() < end:
        value = ready()
        if value:
            return value
        time.sleep(every)
    raise AssertionError(f"timed out: {what}")


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def asking(address, text, immediate=False):
    """What the skill tells an agent: ask, then run the command that the output names."""

    def step(turn):
        if not turn.results:
            option = "--no-queue " if immediate else ""
            return Shell(
                f"rc-troll ask {option}{shlex.quote(address)} {shlex.quote(text)}"
            )
        follow = re.search(r"rc-troll task \S+ --wait", turn.results[0])
        if follow and len(turn.results) == 1 and " held\n" not in turn.results[0]:
            return Shell(follow[0])
        return f"Heard: {turn.results[-1]}"

    return step


class Agent:
    """One real client in its own tmux window, and the model behind it."""

    def __init__(self, rig, kind, name, options, first=True, in_shell=False):
        self.rig, self.kind, self.name = rig, kind, name
        # What the agent does when the words that start a turn contain the key.
        self.on = {}
        self.model = stand_ins.serve(self.brain)
        command = [*self.client(), *options, *([f"I am {name}"] if first else [])]
        window = ("-n", name, "-c", str(rig.work))
        report = ("-P", "-F", "#{pane_id}")
        program = ("bash", "--norc", "-i") if in_shell else command
        self.pane = rig.tmux("new-window", "-d", *report, *window, *program).strip()
        if in_shell:
            self.enter(shlex.join(command))
        self.session = until(f"{name} in the list", self.row, 60)["id"]
        self.address = f"Local/{self.session}"
        if first:
            self.said("Ready.")
        until(f"{name} is free", self.is_free, 60)

    def client(self):
        url = f"http://127.0.0.1:{self.model.server_port}"
        if self.kind == "pi":
            return ["pi", "--model", self.rig.model_of_pi(url)]
        if self.kind == "codex":
            # The home is new and the hooks are the ones of this repository.
            trust = "--dangerously-bypass-hook-trust"
            return [
                "codex",
                trust,
                "-c",
                f'model_providers.stand-in.base_url="{url}/v1"',
            ]
        variables = {
            "ANTHROPIC_BASE_URL": url,
            "ANTHROPIC_AUTH_TOKEN": "stand-in",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            "CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION": "false",
            "DISABLE_AUTOUPDATER": "1",
        }
        return [
            "env",
            *(f"{key}={value}" for key, value in variables.items()),
            "claude",
        ]

    def brain(self, turn):
        for words, step in list(self.on.items()):
            if words in turn.said:
                return step(turn)
        return "Ready."

    def row(self):
        rows = self.rig.call("/api/state")[1]["sessions"]
        return next((row for row in rows if row["paneId"] == self.pane), None)

    def is_listed(self):
        return (self.row() or {}).get("id") == self.session

    def is_free(self):
        row = self.row()
        return row["status"] in ("idle", "needs_you") and not row["needsInput"]

    def screen(self):
        return self.rig.tmux("capture-pane", "-p", "-t", self.pane)

    def type(self, text):
        self.rig.tmux("send-keys", "-t", self.pane, "-l", text)
        until("the typed text", lambda: text[:40] in self.screen())
        time.sleep(0.3)

    def key(self, name):
        self.rig.tmux("send-keys", "-t", self.pane, name)

    def enter(self, line):
        """Type a line for the shell of this pane."""
        self.rig.tmux("send-keys", "-t", self.pane, "-l", line)
        self.key("Enter")

    def say(self, text):
        self.type(text)
        self.key("Enter")

    def got(self, words, seconds=60):
        """The whole text that the model got, once a turn with these words began."""
        turns = self.model.turns

        def found():
            return next((turn.said for turn in list(turns) if words in turn.said), None)

        return until(f"{self.name} gets {words!r}", found, seconds)

    def heard(self, words, seconds=90):
        """A result of the command in the shell tool of this agent."""

        def found():
            results = [
                result for turn in list(self.model.turns) for result in turn.results
            ]
            return next((result for result in results if words in result), None)

        return until(f"{self.name} hears {words!r}", found, seconds)

    def said(self, words):
        """The answer is in the transcript, and nobody has read the task yet."""

        def found():
            answers = [m for m in self.messages() if m["role"] == "assistant"]
            return any(words in (m.get("text") or "") for m in answers)

        until(f"{self.name} says {words!r}", found)

    def ask(self, helper, text=QUESTION, *options):
        """Ask in the name of this agent, but no agent waits for the answer."""
        env = {SENDER[self.kind]: self.session}
        return self.rig.run("ask", *options, helper.address, text, env=env)

    def messages(self):
        path = f"/api/state?session={self.session}&host=Local"
        selected = self.rig.call(path)[1]["selected"]
        return selected["messages"] if selected else []

    def held(self, token="owner.token"):
        path = f"/api/sessions/{self.session}/held?host=Local"
        return self.rig.call(path, token=token)[1]["held"]

    def decide(self, card, action, token="owner.token"):
        """The user of the page reads this card and presses a button."""
        body = {
            "task": card["task"],
            "receiverMode": card["receiverMode"],
            "action": action,
            "expectedHost": "Local",
        }
        return self.rig.call(f"/api/sessions/{self.session}/held", body, token)

    def post(self, text):
        """The user of the page sends a message to this agent."""
        path = f"/api/sessions/{self.session}/messages"
        return self.rig.call(path, {"text": text, "expectedHost": "Local"})

    def terminal(self, action, **values):
        """What the terminal of the page sends: `keys` or `input`."""
        values |= {"expectedHost": "Local", "expectedPaneId": self.pane}
        status, reply = self.rig.call(f"/api/sessions/{self.session}/{action}", values)
        assert status == 200, reply

    def attach(self, text, *pastes):
        """The same with texts that the page shows as cards."""
        fields = [
            ("text", text),
            ("expectedHost", "Local"),
            ("expectedPaneId", self.pane),
            *(("paste", paste) for paste in pastes),
        ]
        edge = "edge-of-a-part"
        name = f"--{edge}\r\nContent-Disposition: form-data; name="
        body = "".join(f'{name}"{key}"\r\n\r\n{value}\r\n' for key, value in fields)
        headers = {
            "Origin": f"http://127.0.0.1:{self.rig.port}",
            "Content-Type": f"multipart/form-data; boundary={edge}",
            "X-RC-Troll-Attachments": "1",
        }
        path = f"/api/sessions/{self.session}/attachments"
        return self.rig.call(path, f"{body}--{edge}--\r\n".encode(), headers=headers)

    def write(self, text):
        status, reply = self.post(text)
        assert status == 200, reply


class Rig:
    """One private home, tmux server and console server for all agents."""

    def __init__(self, binary):
        self.root = Path(tempfile.mkdtemp(prefix="rct-message-", dir="/tmp")).resolve()
        self.home, self.work = self.root / "home", self.root / "work"
        self.config = self.home / ".config/remote-come-troll/config.toml"
        self.state = self.home / ".local/state/rc-troll"
        self.server, self.agents, self.port = None, [], free_port()
        self.clients = [name for name in FULL if shutil.which(name)]
        self.models = threading.Lock()
        folders = (
            ".claude",
            ".codex/rules",
            ".pi/agent/extensions",
            ".config/remote-come-troll",
        )
        for folder in (
            self.work,
            self.root / "bin",
            *(self.home / name for name in folders),
        ):
            folder.mkdir(parents=True)
        # Homebrew installs a link too, and the Codex rule must name that link.
        self.program = self.root / "bin/rc-troll"
        self.program.symlink_to(binary)
        # A login shell on macOS sorts PATH again, and an installed copy would come first.
        for name in (".profile", ".zprofile"):
            (self.home / name).write_text(
                f'export PATH="{self.program.parent}:$PATH"\n'
            )
        # Only what a client needs to run. No key or token of this machine goes along.
        self.env = {
            "PATH": f"{self.root / 'bin'}:{os.environ['PATH']}",
            "HOME": str(self.home),
            "TERM": "xterm-256color",
            "LANG": "en_US.UTF-8",
            "SHELL": "/bin/sh",
            "EDITOR": "vim -u NONE",
            "TMUX_TMPDIR": str(self.root),
            # Pi asks for a new version at each start.
            "PI_OFFLINE": "1",
        }
        self.configure_clients()
        self.pair_a_phone()
        self.switch(True)
        self.install()
        size = ("-x", "130", "-y", "45")
        self.tmux("new-session", "-d", "-s", "probe", *size, "cat")
        self.tmux("set-option", "-g", "default-size", "130x45")
        self.start_server()

    def configure_clients(self):
        project = {
            "hasTrustDialogAccepted": True,
            "hasCompletedProjectOnboarding": True,
        }
        state = {"hasCompletedOnboarding": True, "projects": {str(self.work): project}}
        (self.home / ".claude.json").write_text(json.dumps(state))
        settings = {
            "permissions": {"allow": ["Bash(rc-troll:*)"]},
            "skipDangerousModePermissionPrompt": True,
        }
        (self.home / ".claude/settings.json").write_text(json.dumps(settings))
        (self.home / ".codex/config.toml").write_text(
            'model = "gpt-5"\nmodel_provider = "stand-in"\n'
            "check_for_update_on_startup = false\n"
            '[model_providers.stand-in]\nname = "stand-in"\n'
            'base_url = "http://127.0.0.1:9/v1"\nwire_api = "responses"\n'
            f'[projects."{self.work}"]\ntrust_level = "trusted"\n'
        )
        (self.home / ".pi/agent/extensions/made-up.ts").write_text(EXTENSION)
        # The two lines that the command tells the user to add. A sandbox needs them.
        (self.home / ".codex/rules/rc-troll.rules").write_text(
            'prefix_rule(pattern=["rc-troll", ["agents", "ask", "task"]], decision="allow")\n'
            f'host_executable(name="rc-troll", paths=["{self.program}"])\n'
        )

    def pair_a_phone(self):
        """The server keeps only the hash. The token itself lies there for this probe alone."""
        self.state.mkdir(parents=True, mode=0o700)
        token = secrets.token_hex(32)
        digest = hashlib.sha256(token.encode()).hexdigest()
        device = {"peer": "a" * 64, "token_hash": digest}
        trust = {"version": 1, "devices": [device], "revoked": []}
        for name, text in (
            ("phone.token", token),
            ("trust.json", json.dumps(trust)),
        ):
            (self.state / name).write_text(text)
            (self.state / name).chmod(0o600)

    def alert(self, agent):
        """What the background stream of the phone says about this agent."""
        request = urllib.request.Request(
            f"http://127.0.0.1:{self.port}/api/events?brief=1&once=1",
            headers={"Authorization": f"Bearer {self.token('phone.token')}"},
        )
        with urllib.request.urlopen(request, timeout=40) as reply:
            data = next(line for line in reply if line.startswith(b"data:"))
        rows = json.loads(data[5:])["sessions"]
        return next(row for row in rows if row["id"] == agent.session)

    def model_of_pi(self, url):
        """Each agent has its own model, but every session of Pi reads the same file."""
        name = f"stand-in-{url.rsplit(':', 1)[1]}"
        path = self.home / ".pi/agent/models.json"
        model = {"id": "made-up", "contextWindow": 200_000, "maxTokens": 1000}
        provider = {
            "baseUrl": url,
            "api": "anthropic-messages",
            "apiKey": "stand-in",
            "models": [model],
        }
        with self.models:
            known = json.loads(path.read_text()) if path.exists() else {"providers": {}}
            known["providers"][name] = provider
            fresh = path.with_suffix(".new")
            fresh.write_text(json.dumps(known))
            fresh.replace(path)
        return f"{name}/made-up"

    def switch(self, on):
        self.config.write_text(
            f"version=1\n[server]\nport={self.port}\n[usage]\nproviders=[]\n"
            f"[agent_messages]\nenabled={str(on).lower()}\n"
        )

    def install(self):
        """The real setup: recorder, hooks and skill for each client."""
        for name in self.clients:
            result = self.run("setup", "--json", "--component", name, "--apply")
            assert result.returncode == 0, result.stdout + result.stderr

    def run(self, *args, env=None):
        command = [str(self.program), *args]
        env = {**self.env, **(env or {})}
        return subprocess.run(
            command, cwd=self.work, env=env, text=True, capture_output=True, timeout=120
        )

    def start_server(self):
        output = (self.root / "server.log").open("a")
        command = [str(self.program), "serve", "--no-connect"]
        self.server = subprocess.Popen(
            command, env=self.env, stdout=output, stderr=output
        )
        until("the server", self.answers)

    def answers(self):
        try:
            return self.call("/api/state")[0] == 200
        except (OSError, FileNotFoundError):
            return False

    def token(self, name):
        return (self.state / name).read_text().strip()

    def call(self, path, body=None, token="owner.token", headers=None):
        origin = f"http://127.0.0.1:{self.port}"
        if isinstance(body, dict):
            body = json.dumps(body).encode()
        request = urllib.request.Request(
            f"{origin}{path}",
            body,
            {
                "Authorization": f"Bearer {self.token(token)}",
                "Content-Type": "application/json",
                **({"Origin": origin} if headers is None else headers),
            },
        )
        try:
            with urllib.request.urlopen(request, timeout=40) as reply:
                return reply.status, json.load(reply)
        except urllib.error.HTTPError as error:
            return error.code, json.loads(error.read() or b"{}")

    def tmux(self, *args):
        command = ["tmux", "-f", "/dev/null", *args]
        result = subprocess.run(command, env=self.env, text=True, capture_output=True)
        assert result.returncode == 0, result.stderr
        return result.stdout

    def agent(self, kind, name, options=FULL, first=True, in_shell=False):
        agent = Agent(self, kind, name, options[kind], first, in_shell)
        self.agents.append(agent)
        return agent

    def pair(self, case, asker="claude", helper="codex", rights=FULL, own=FULL):
        """An agent that asks on the word of its user, and one that knows the answer. The helper
        has its `own` rights."""
        with ThreadPoolExecutor() as pool:
            first = pool.submit(self.agent, asker, f"{case} asker", rights)
            second = pool.submit(self.agent, helper, f"{case} helper", own)
            asker, helper = first.result(), second.result()
        helper.on[QUESTION] = lambda turn: ANSWER
        asker.on["Ask the helper"] = asking(helper.address, QUESTION)
        return asker, helper

    def close(self):
        if self.server:
            self.server.terminate()
            self.server.wait(10)
        subprocess.run(["tmux", "kill-server"], env=self.env, capture_output=True)
        for agent in self.agents:
            agent.model.shutdown()
            agent.model.server_close()
        for _ in range(5):
            # Codex leaves a helper that writes its files again. The path names this home only.
            helpers = f"^{re.escape(str(self.root))}/home/"
            subprocess.run(["pkill", "-9", "-f", helpers], capture_output=True)
            shutil.rmtree(self.root, ignore_errors=True)
            if not self.root.exists():
                return
            time.sleep(0.5)


def sent(result):
    """The address of the task, once its message is in the pane."""
    assert " sent\n" in result.stdout, result
    return result.stdout.split()[0]


def look_again(asker, address):
    """The user tells the agent that asked to read its task once more."""
    asker.on["Look again"] = lambda turn: (
        f"Heard: {turn.results[-1]}"
        if turn.results
        else Shell(f"rc-troll task {shlex.quote(address)} --wait")
    )
    asker.say("Look again")


def one_answer(asker_kind, helper_kind):
    def check(rig):
        case = f"{asker_kind} to {helper_kind}"
        asker, helper = rig.pair(case, asker_kind, helper_kind)
        asker.say("Ask the helper")
        asker.heard(f"done\n\n{ANSWER}")
        # The helper knows that this is not its user, and which session asked.
        text = helper.got(QUESTION)
        assert "not from the user" in text and text.endswith(f"\n\n{QUESTION}"), text
        # The console shows the message with its sender and without the technical line.
        shown = next(m for m in helper.messages() if m.get("from"))
        assert shown["text"] == QUESTION, shown
        assert shown["from"]["agent"] == asker_kind.capitalize(), shown
        assert shown["from"]["step"] == 1 and shown["from"]["host"] == "Local", shown
        assert shown["from"]["title"] == asker.row()["title"], shown

    return check


def a_chain_counts_its_steps(rig):
    asker, middle = rig.pair("chain")
    last = rig.agent("claude", "chain end")
    last.on[QUESTION] = lambda turn: ANSWER
    middle.on["Find it out"] = asking(last.address, QUESTION)
    asker.on["Ask the helper"] = asking(middle.address, "Find it out")
    asker.say("Ask the helper")
    assert "step 2 of 4" in last.got(QUESTION), last.got(QUESTION)
    assert ANSWER in asker.heard("done\n\nHeard:"), asker.model.turns


def held_until_the_user_decides(kind, receiver="claude"):
    def check(rig):
        asker, helper = rig.pair(f"held {kind} {receiver}", kind, receiver, LIMITED)
        asker.say("Ask the helper")
        asker.heard("held")
        card = until("the held message", helper.held)[0]
        assert card["text"] == QUESTION and card["reason"], card
        entry = {key: card[key] for key in ("task", "receiverMode")}
        assert helper.row()["held"] == [entry], helper.row()
        assert not any(QUESTION in turn.said for turn in helper.model.turns), (
            "it arrived"
        )
        # The user presses the button, so the message may end the view of older rows.
        rig.tmux("copy-mode", "-t", helper.pane)
        status, reply = helper.decide(card, "release")
        assert status == 200, reply
        helper.got(QUESTION)
        look_again(asker, f"{helper.address}/{card['task']}")
        asker.heard(f"done\n\n{ANSWER}")
        assert not helper.held() and not helper.row().get("held"), helper.row()

    return check


def a_paired_phone_hears_of_it_and_decides(rig):
    asker, helper = rig.pair("phone", "claude", "claude", LIMITED)
    asker.say("Ask the helper")
    asker.heard("held")
    card = until("the held message", lambda: helper.held("phone.token"))[0]
    row = rig.alert(helper)
    call = {key: row[key] for key in ("kind", "detail", "mark")}
    mark = {"task": card["task"]}
    assert call == {"kind": "needs", "detail": "message", "mark": mark}, row
    assert QUESTION not in json.dumps(row), "the lock screen would show it"
    status, reply = helper.decide(card, "release", "phone.token")
    assert status == 200, reply
    helper.got(QUESTION)
    assert rig.alert(helper)["detail"] != "message", rig.alert(helper)


def a_dropped_message_never_arrives(rig):
    asker, helper = rig.pair("drop", "claude", "codex", LIMITED)
    asker.say("Ask the helper")
    asker.heard("held")
    card = until("the held message", helper.held)[0]
    assert helper.decide(card, "drop")[0] == 200
    look_again(asker, f"{helper.address}/{card['task']}")
    asker.heard("hold_dropped")
    assert helper.decide(card, "release")[1]["code"] == "not_held"
    assert not any(QUESTION in turn.said for turn in helper.model.turns), "it arrived"


def a_file_behind_a_mark_waits_for_the_user(rig):
    """Claude Code opens the file of such a word before it asks anybody."""
    asker, helper = rig.pair("mention", "claude", "claude", LIMITED, LIMITED)
    private = rig.work / "private.txt"
    private.write_text("Only the user reads this.")
    # The client takes out what nobody sees, and then it finds the word.
    for hidden in ("", "\u200b", "\ufe0f", "\u180e"):
        text = f"{QUESTION} It is in {hidden}@{private} for you."
        result = asker.ask(helper, text)
        assert result.returncode == 4 and " held\n" in result.stdout, result
        card = helper.held()[0]
        assert "file with @" in card["reason"], card
        assert helper.decide(card, "drop")[0] == 200
    assert not any(QUESTION in turn.said for turn in helper.model.turns), "it arrived"
    # The same mode on both sides, and no such word: nobody has to decide.
    sent(asker.ask(helper))


def another_mode_needs_another_decision(rig):
    asker, helper = rig.pair("mode", "codex", "claude", LIMITED, LIMITED)
    assert " held\n" in asker.ask(helper).stdout
    first = helper.held()[0]
    helper.key("BTab")
    until("the other mode", lambda: "accept edits on" in helper.screen())
    # Two devices show the first card, and the second one did not read the news.
    for _ in range(2):
        status, reply = helper.decide(first, "release")
        assert (status, reply["code"]) == (409, "mode_changed"), reply
    second = helper.held()[0]
    modes = first["receiverMode"], second["receiverMode"]
    assert modes == ("default", "acceptEdits"), modes
    assert helper.decide(second, "release")[0] == 200
    helper.got(QUESTION)


def a_mode_that_nobody_can_read_is_unknown(rig):
    """A narrow pane cuts the name of the mode."""
    asker, helper = rig.pair("narrow", "claude", "claude")
    rig.tmux("resize-window", "-t", helper.pane, "-x", "20", "-y", "45")
    until("the narrow pane", lambda: "bypass permissions on" not in helper.screen())
    assert " held\n" in asker.ask(helper).stdout, helper.screen()
    assert helper.held()[0]["receiverMode"] == "unknown", helper.held()


def a_low_pane_hides_the_mode(rig):
    """Claude Code has no row for its mode then, and it writes no record of a change."""
    asker, helper = rig.pair("low", "claude", "claude", LIMITED, LIMITED)
    for agent in (asker, helper):
        rig.tmux("resize-window", "-t", agent.pane, "-x", "130", "-y", "9")
        until("the low pane", lambda: "manual mode on" not in agent.screen())
    helper.key("BTab")
    assert " held\n" in asker.ask(helper).stdout, helper.screen()
    card = helper.held()[0]
    assert card["senderMode"] == card["receiverMode"] == "unknown", card
    assert helper.decide(card, "release")[0] == 200
    helper.got(QUESTION)


def a_last_word_with_a_mark_goes_out(kind, *words):
    """An Enter would only pick from the list for such a word, or start a new line."""

    def check(rig):
        asker, helper = rig.pair(f"mark {kind}", "claude", kind)
        for word in words:
            text = f"{QUESTION} It is about {word}"
            sent(asker.ask(helper, text))
            helper.got(text)
            until("the end of the turn", helper.is_free)

    return check


def characters_that_nobody_sees_keep_no_message_back(rig):
    """Claude Code takes no Enter after a paste with a mark that turns the text."""
    asker, helper = rig.pair("signs", "claude", "claude")
    sent(asker.ask(helper, f"{QUESTION} \u202aNow\u202c \u200bplease"))
    helper.got(f"{QUESTION} Now please")
    until("the end of the turn", helper.is_free)
    helper.write("Call \u202a+1 555\u202c")
    helper.got("Call +1 555")


def words_of_an_open_question_are_refused(rig):
    """The check after the paste would take them for a dialog, and keep the Enter back."""
    asker, helper = rig.pair("prompt", "claude", "claude")
    for hidden in ("", "\u200b"):
        text = f"It prints: Do you want to pro{hidden}ceed? Which flag skips it?"
        result = asker.ask(helper, text)
        assert "error prompt_words:" in result.stderr, result
    assert "flag" not in helper.screen(), helper.screen()


def a_busy_agent_is_left_alone(kind):
    def check(rig):
        asker, helper = rig.pair(f"busy {kind}", "claude", kind)
        helper.on["Work"] = lambda turn: (
            "Finished." if turn.results else Shell("sleep 12")
        )
        helper.say("Work")
        until("the helper works", lambda: helper.row()["status"] == "busy")
        asker.on["Ask the helper"] = asking(helper.address, QUESTION, immediate=True)
        asker.say("Ask the helper")
        asker.heard("error busy:")
        until("the end of the work", helper.is_free)
        assert not any(QUESTION in turn.said for turn in helper.model.turns), (
            "it arrived"
        )

    return check


def a_draft_stays_as_it_is(kind):
    def check(rig):
        asker, helper = rig.pair(f"draft {kind}", "claude", kind)
        helper.type("half a sentence")
        asker.on["Ask the helper"] = asking(helper.address, QUESTION, immediate=True)
        asker.say("Ask the helper")
        asker.heard("error draft:")
        assert "half a sentence" in helper.screen(), helper.screen()
        assert not any(QUESTION in turn.said for turn in helper.model.turns), (
            "it arrived"
        )

    return check


def a_queued_question_waits_for_the_draft(rig):
    """Two Codex clients, one draft, a cancellation and a retry with the same id."""
    asker, helper = rig.pair("queued", "codex", "codex")
    draft = "Keep this draft"
    helper.type(draft)
    sender = {SENDER[asker.kind]: asker.session}

    def queue(text, request):
        result = asker.ask(helper, text, "--request-id", request)
        assert result.returncode == 0 and " queued\n" in result.stdout, result
        return result.stdout.split()[0]

    withdrawn = "Withdraw this question"
    first = queue(withdrawn, "withdraw")
    canceled = rig.run("task", first, "--cancel", env=sender)
    assert canceled.stdout == "canceled\n", canceled
    address = queue(QUESTION, "repeat")
    assert queue(QUESTION, "repeat") == address
    assert draft in helper.screen()
    helper.key("Enter")
    assert helper.got(draft).strip() == draft
    answer = rig.run("task", address, "--wait", env=sender)
    assert answer.stdout.startswith(f"done\n\n{ANSWER}"), answer
    received = [turn.said for turn in helper.model.turns]
    assert not any(withdrawn in text for text in received)
    assert sum(QUESTION in text for text in received) == 1


def an_open_menu_gets_no_key(kind):
    """A letter is a command there. In the hook list of Codex, `t` means "trust all"."""
    command, title = {
        "claude": ("/model", "Select model"),
        "codex": ("/hooks", "Lifecycle hooks"),
        "pi": ("/model", "Enter to select"),
    }[kind]

    def check(rig):
        asker, helper = rig.pair(f"menu {kind}", "claude", kind)
        helper.say(command)
        until("the menu", lambda: title in helper.screen())
        before = helper.screen()
        asker.on["Ask the helper"] = asking(helper.address, QUESTION, immediate=True)
        asker.say("Ask the helper")
        asker.heard("error waiting:")
        # The page gets the same check, and it tells its user about the menu.
        for scrolled in (False, True):
            if scrolled:
                rig.tmux("copy-mode", "-t", helper.pane)
            status, reply = helper.post("Hello")
            assert (status, reply["code"]) == (409, "permission_prompt"), reply
            assert helper.screen() == before, helper.screen()

    return check


def an_open_editor_gets_no_text(kind):
    """Ctrl+G opens the message of the user in an editor, which takes a text as commands."""

    def check(rig):
        asker, helper = rig.pair(f"editor {kind}", "claude", kind)
        helper.key("C-g")
        until("the editor", lambda: "~\n~\n~" in helper.screen())
        before = helper.screen()
        status, reply = helper.post("Hello")
        assert (status, reply["code"]) == (409, "permission_prompt"), reply
        assert "Ctrl+G" in reply["error"], reply
        asked = asker.ask(helper, QUESTION, "--no-queue")
        assert asked.returncode == 1 and "error waiting:" in asked.stderr, asked
        assert helper.screen() == before, helper.screen()
        helper.enter(":q")
        until("no editor", lambda: "~\n~\n~" not in helper.screen())
        helper.write("Hello again")
        helper.got("Hello again")

    return check


def another_view_takes_no_message(kind, words, *keys, at_work=False):
    """A text gets lost there, or the Enter takes an old message. The page says so."""

    def check(rig):
        agent = rig.agent(kind, f"another view {kind} {len(keys)} {at_work}")
        if at_work:
            slow = Shell("sleep 8")
            agent.on["Take your time"] = lambda turn: "Done." if turn.results else slow
            agent.write("Take your time")
            until("the work", lambda: not agent.is_free())
        for key in keys:
            agent.key(key)
            time.sleep(0.5)
        until("the view", lambda: words in agent.screen())
        status, reply = agent.post("Hello")
        assert (status, reply["code"]) == (409, "permission_prompt"), reply
        agent.key("Escape")
        until("the input box", lambda: words not in agent.screen())
        until("the agent is free", agent.is_free)
        agent.write("Hello")
        agent.got("Hello")

    return check


def a_stopped_agent_gets_no_message(kind):
    """After Ctrl+Z the shell reads the pane, and it would run the message as a command."""

    def check(rig):
        agent = rig.agent(kind, f"stopped {kind}", in_shell=True)
        agent.key("C-z")
        until("the shell", lambda: agent.screen().rstrip().endswith("$"))
        # `bg` lets Codex work on, but the shell keeps the pane. `fg` brings each agent back, and
        # the user can type both from the page.
        for command in ("bg", "fg"):
            status, reply = agent.post("touch made-up")
            assert (status, reply["code"]) == (409, "permission_prompt"), reply
            assert "touch" not in agent.screen(), agent.screen()
            agent.terminal("input", kind="text", text=command)
            agent.terminal("keys", key="Enter")
            time.sleep(1)
        until("the agent", lambda: not agent.screen().rstrip().endswith(("$", "fg")))
        time.sleep(2)
        agent.write("Hello again")
        agent.got("Hello again")

    return check


def a_run_without_a_screen_gets_no_message(rig):
    """It has a row and the pane of the agent that started it. That agent would get the text."""
    agent = rig.agent("claude", "starts a run")
    agent.on["A slow answer"] = lambda turn: time.sleep(10) or "Ready."
    command = shlex.join([*agent.client(), "-p", "A slow answer"])
    start = Shell(f"{command} </dev/null")
    agent.on["Start it"] = lambda turn: "Done." if turn.results else start
    agent.write("Start it")

    def row_of_the_run():
        rows = rig.call("/api/state")[1]["sessions"]
        rows = [row for row in rows if row["paneId"] == agent.pane]
        return next((row for row in rows if row["id"] != agent.session), None)

    run = until("the row of the run", row_of_the_run)
    message = {"text": "Hello run", "expectedHost": "Local"}
    status, reply = rig.call(f"/api/sessions/{run['id']}/messages", message)
    assert (status, reply["code"]) == (409, "permission_prompt"), reply
    assert "Hello run" not in agent.screen(), agent.screen()


def an_agent_ends_no_view_of_a_person(rig):
    asker, helper = rig.pair("reading", "claude", "claude")
    rig.tmux("copy-mode", "-t", helper.pane)
    result = asker.ask(helper, QUESTION, "--no-queue")
    assert "error busy: Somebody looks at older rows" in result.stderr, result
    views = rig.tmux("display-message", "-p", "-t", helper.pane, "#{pane_in_mode}")
    assert views.strip() == "1", views
    rig.tmux("copy-mode", "-q", "-t", helper.pane)
    sent(asker.ask(helper))
    helper.got(QUESTION)


def a_scrolled_pane_gets_the_whole_message(kind):
    """tmux keeps the Enter for itself then, and it pastes each line as if somebody typed it."""

    def check(rig):
        agent = rig.agent(kind, f"scrolled {kind}")
        # A second view can lie on the first one.
        for text, *more in (
            ("Hello again",),
            ("Two lines\nin one message", "clock-mode"),
        ):
            until("the agent is free", agent.is_free)
            for view in ("copy-mode", *more):
                rig.tmux(view, "-t", agent.pane)
            agent.write(text)
            first = text.splitlines()[0]
            assert agent.got(first) == text, agent.got(first)

    return check


def each_text_keeps_its_own_lines(kind):
    """A part of the page ends its line, so its last word never touches the next one."""

    def check(rig):
        helper = rig.agent(kind, f"parts {kind}")
        # A client can show a long text as one mark, and a short one as it is.
        for rows in (3, 12, 200):
            first, second = (
                [f"{name} row {number} of {rows}" for number in range(1, rows + 1)]
                for name in ("first", "second")
            )
            words = f"Read {rows}"
            parts = "\n".join(first), "\n".join(second) + "\n"
            status, reply = helper.attach(words, *parts)
            assert status == 200, reply
            asked = helper.got(words)

            def last_message():
                own = [m["text"] for m in helper.messages() if m["role"] == "user"]
                return own[-1] if words in own[-1] else None

            shown = until("the message on the page", last_message)
            until("the end of the turn", helper.is_free)
            for text in (asked, shown):
                # Claude Code can put a mark around the texts, and the page takes it out.
                lines = [line for line in text.splitlines() if line.strip()]
                lines = [line for line in lines if text is shown or line[0] != "<"]
                assert lines == [*first, *second, words], text[-300:]

    return check


def the_user_of_the_helper_is_asked_first(kind):
    chosen = {"claude": "1. Blue", "pi": "→ Blue"}[kind]
    options = [
        {"label": name, "description": f"About {name}"} for name in ("Blue", "Red")
    ]
    choice = {"question": "Which one?", "header": "Color", "multiSelect": False}
    # Pi runs both at once, and the end of the command must not end the call for the user.
    beside = Shell("sleep 2") if kind == "pi" else None
    question = Asks([{**choice, "options": options}], beside)

    def check(rig):
        asker, helper = rig.pair(f"waiting {kind}", "codex", kind)
        helper.on[QUESTION] = lambda turn: ANSWER if turn.results else question
        asker.say("Ask the helper")
        result = asker.heard("waiting")
        assert "code 4" in result, result
        until("the question on the screen", lambda: chosen in helper.screen())
        time.sleep(3)
        assert helper.row()["needsInput"], helper.row()

        def answered():
            """Claude ignores a key in the first moment of a dialog, so press again."""
            helper.key("Enter")
            time.sleep(0.5)
            return chosen not in helper.screen()

        until("the end of the question", answered)
        task = next(m["from"]["task"] for m in helper.messages() if m.get("from"))
        look_again(asker, f"{helper.address}/{task}")
        asker.heard(f"done\n\n{ANSWER}")

    return check


def a_dialog_with_several_lines_gets_no_text(rig):
    """Its box looks like the one for messages, and an Enter there starts a summary."""
    asker, helper = rig.pair("lines pi", "claude", "pi")
    helper.say("Second words")
    helper.said("Ready.")
    until("the helper is free", helper.is_free)
    helper.say("/tree")
    until("the tree", lambda: "Session Tree" in helper.screen())
    for key in ("Up", "Up", "Enter"):
        helper.key(key)
        time.sleep(0.3)
    until("the choice", lambda: "custom prompt" in helper.screen())
    for key in ("Down", "Down", "Enter"):
        helper.key(key)
        time.sleep(0.3)
    until("the dialog", lambda: "submit" in helper.screen())
    before = helper.screen()
    asker.on["Ask the helper"] = asking(helper.address, QUESTION, immediate=True)
    asker.say("Ask the helper")
    asker.heard("error waiting:")
    status, reply = helper.post("Hello")
    assert (status, reply["code"]) == (409, "permission_prompt"), reply
    assert helper.screen() == before, helper.screen()


def an_extension_changes_no_answer(rig):
    """It wakes the agent for work of its own, before anybody has read the task."""
    asker, helper = rig.pair("wake pi", "claude", "pi")
    address = sent(asker.ask(helper))
    helper.said(ANSWER)
    until("the helper is free", helper.is_free)
    helper.on["The timer rings"] = lambda turn: "The timer rang."
    helper.say("/wake")
    helper.said("The timer rang.")
    look_again(asker, address)
    asker.heard(f"done\n\n{ANSWER}")


def a_name_with_a_dot_is_a_session_too(rig):
    """`pi --session-id` takes any name with letters, digits, dots and lines."""
    named = {"pi": ("--session-id", "release-1.2")}
    helper = rig.agent("pi", "dots helper", named)
    assert helper.address == "Local/release-1.2", helper.address
    asker = rig.agent("claude", "dots asker")
    for one, other in ((asker, helper), (helper, asker)):
        other.on[QUESTION] = lambda turn: ANSWER
        one.on["Ask the other"] = asking(other.address, QUESTION)
        one.say("Ask the other")
        one.heard(f"done\n\n{ANSWER}")


def an_interrupted_agent_gives_no_answer(kind):
    def check(rig):
        asker, helper = rig.pair(f"interrupted {kind}", "claude", kind)
        helper.on[QUESTION] = lambda turn: Shell("sleep 30")
        asker.say("Ask the helper")
        helper.got(QUESTION)
        time.sleep(2)
        helper.key("Escape")
        asker.heard("interrupted")

    return check


def a_broken_turn_gives_no_answer(kind):
    def check(rig):
        asker, helper = rig.pair(f"broken {kind}", "claude", kind)
        helper.on[QUESTION] = lambda turn: Breaks()
        asker.say("Ask the helper")
        asker.heard("got an error from its model")

    return check


def a_new_try_is_not_the_end(rig):
    """Pi writes each broken try into its transcript, and then it goes on."""
    asker, helper = rig.pair("retried", "claude", "pi")
    tries = iter([Breaks(529), Breaks(529)])
    helper.on[QUESTION] = lambda turn: next(tries, ANSWER)
    asker.say("Ask the helper")
    asker.heard(f"done\n\n{ANSWER}")


def a_closed_agent_gives_no_answer(rig):
    asker, helper = rig.pair("closed")
    helper.on[QUESTION] = lambda turn: Shell("sleep 60")
    asker.say("Ask the helper")
    helper.got(QUESTION)
    rig.tmux("kill-pane", "-t", helper.pane)
    asker.heard("closed")


def an_answer_outlives_its_session(case, kind, leave):
    """Nobody reads the task before the helper is gone, but its transcript is still there."""

    def check(rig):
        asker, helper = rig.pair(case, "claude", kind)
        task = sent(asker.ask(helper))
        helper.said(ANSWER)
        until("the end of the turn", helper.is_free)
        leave(rig, helper)
        until("the end of the session", lambda: not helper.is_listed())
        result = rig.run("task", task)
        assert result.stdout == f"done\n\n{ANSWER}\n", result

    return check


def close_the_pane(rig, helper):
    rig.tmux("kill-pane", "-t", helper.pane)


def clear_the_session(_, helper):
    helper.say("/clear")


def start_a_new_session(_, helper):
    helper.say("/new")


def a_full_context_does_not_end_the_task(rig):
    """Claude sums the conversation up in the middle of a turn, and then it goes on."""
    asker, helper = rig.pair("compacted", "codex", "claude")

    def fill(_):
        helper.model.usage = {**stand_ins.USAGE, "input_tokens": 990_000}
        return Shell("sleep 5; seq 1 2000")

    def go_on(_):
        helper.model.usage = stand_ins.USAGE
        return ANSWER

    helper.on["This session is being continued"] = go_on
    helper.on["Respond with TEXT ONLY"] = lambda turn: "Summary: made up."
    helper.on[QUESTION] = fill
    asker.say("Ask the helper")
    asker.heard(f"done\n\n{ANSWER}")
    helper.got("This session is being continued")


def the_last_words_count(rig):
    """Claude ends a turn while its background work goes on, and then it wakes up."""
    asker, helper = rig.pair("background", "codex", "claude")

    def work(turn):
        if turn.woken:
            return ANSWER
        return "I wait for it." if turn.results else Shell("sleep 8", background=True)

    helper.on[QUESTION] = work
    asker.say("Ask the helper")
    asker.heard(f"done\n\n{ANSWER}")


def two_messages_in_one_turn_are_named(kind):
    def check(rig):
        asker, helper = rig.pair(f"mixed {kind}", "claude", kind)
        helper.on[QUESTION] = lambda turn: ANSWER if turn.results else Shell("sleep 9")
        helper.on["And the time"] = lambda turn: ANSWER
        asker.say("Ask the helper")
        helper.got(QUESTION)
        time.sleep(1.5)
        helper.say("And the time")
        assert "mixed" in asker.heard(ANSWER), asker.heard(ANSWER)

    return check


def every_character_arrives(kind, receiver="claude"):
    def check(rig):
        text = 'It\'s "all" of it: $HOME `x` $(date) [y] {z} * ? ~ ! # \\ ; | & > <\n台灣，好。'
        asker, helper = rig.pair(f"characters {kind} {receiver}", kind, receiver)
        helper.on["It's"] = lambda turn: ANSWER
        asker.on["Ask the helper"] = asking(helper.address, text)
        asker.say("Ask the helper")
        asker.heard(f"done\n\n{ANSWER}")
        # Claude Code puts tags around a longer paste. The console leaves them out.
        assert f"\n\n{text}" in helper.got("It's"), helper.got("It's")
        shown = next(m for m in helper.messages() if m.get("from"))
        assert shown["text"] == text, shown

    return check


def a_long_message_arrives_whole(kind):
    """The input box shows only a short mark for it."""

    def check(rig):
        asker, helper = rig.pair(f"long {kind}", "claude", kind)
        text = "\n".join(f"Line {number} of the plan" for number in range(1, 80))
        sent(asker.ask(helper, text))
        assert text in helper.got("Line 79"), helper.got("Line 79")

    return check


def a_new_session_can_be_asked(kind):
    """The client writes no transcript before its first message."""

    def check(rig):
        asker = rig.agent("codex", f"new {kind} asker")
        helper = rig.agent(kind, f"new {kind} helper", first=False)
        helper.on[QUESTION] = lambda turn: ANSWER
        asker.on["Ask the helper"] = asking(helper.address, QUESTION)
        asker.say("Ask the helper")
        asker.heard(f"done\n\n{ANSWER}")

    return check


def a_new_session_reads_that_it_can_ask(kind):
    def check(rig):
        agent = rig.agent(kind, f"note {kind}")
        assert NOTE in agent.model.last, "its model read nothing about it"

    return check


def the_page_gives_a_new_name(kind, command):
    def check(rig):
        agent = rig.agent(kind, f"named {kind}")
        agent.write(f"{command} Night shift")
        until("the new name", lambda: agent.row()["title"] == "Night shift")
        agent.write("Hello again")
        agent.got("Hello again")

    return check


def a_new_session_can_ask(kind):
    """In its first turn the list knows the session, but not its transcript."""

    def check(rig):
        helper = rig.agent("claude", f"first {kind} helper")
        helper.on[QUESTION] = lambda turn: ANSWER
        asker = rig.agent(kind, f"first {kind} asker", first=False)
        asker.on["Ask the helper"] = asking(helper.address, QUESTION)
        asker.say("Ask the helper")
        asker.heard(f"done\n\n{ANSWER}")

    return check


def each_token_opens_its_own_part(rig):
    status, listed = rig.call("/api/a2a/agents", token="agent.token", headers={})
    assert status == 200 and "agents" in listed, listed
    foreign = {"Origin": f"http://127.0.0.1:{rig.port}"}
    for path, token, headers in (
        ("/api/state", "agent.token", {}),
        ("/api/a2a/agents", "owner.token", {}),
        ("/api/a2a/agents", "agent.token", foreign),
    ):
        status, reply = rig.call(path, token=token, headers=headers)
        assert status in (401, 403), (path, token, headers, status, reply)
    modes = {
        (rig.state / name).stat().st_mode & 0o777
        for name in ("agent.token", "owner.token")
    }
    assert modes == {0o600}, modes


def the_list_names_every_other_agent(rig):
    asker, helper = rig.pair("list")
    own = {"CLAUDE_CODE_SESSION_ID": asker.session}
    result = rig.run("agents", env=own)
    lines = [line.split("\t") for line in result.stdout.splitlines()]
    row = next(line for line in lines if line[0] == helper.address)
    assert row[1:] == ["idle", "Codex", helper.row()["title"], str(rig.work)], row
    assert asker.address not in result.stdout, result.stdout
    refused = rig.run("ask", asker.address, "Hi", env=own)
    assert refused.returncode == 1 and "error self:" in refused.stderr, refused


CASES = {
    "claude-codex": one_answer("claude", "codex"),
    "codex-claude": one_answer("codex", "claude"),
    "claude-claude": one_answer("claude", "claude"),
    "codex-codex": one_answer("codex", "codex"),
    "claude-pi": one_answer("claude", "pi"),
    "pi-claude": one_answer("pi", "claude"),
    "pi-pi": one_answer("pi", "pi"),
    "chain": a_chain_counts_its_steps,
    "held-claude": held_until_the_user_decides("claude"),
    "held-codex": held_until_the_user_decides("codex"),
    "held-phone": a_paired_phone_hears_of_it_and_decides,
    "held-pi": held_until_the_user_decides("claude", "pi"),
    "dropped": a_dropped_message_never_arrives,
    "mention": a_file_behind_a_mark_waits_for_the_user,
    "mode": another_mode_needs_another_decision,
    "narrow": a_mode_that_nobody_can_read_is_unknown,
    "low": a_low_pane_hides_the_mode,
    "signs": characters_that_nobody_sees_keep_no_message_back,
    "mark-claude": a_last_word_with_a_mark_goes_out(
        "claude", "@/etc/hosts", "@notes", "C:\\temp\\", ":up"
    ),
    "mark-codex": a_last_word_with_a_mark_goes_out(
        "codex", "$ask-another-agent", "@notes", "C:\\temp\\"
    ),
    "mark-pi": a_last_word_with_a_mark_goes_out(
        "pi", "@/etc/hosts", "@notes", "C:\\temp\\", ":up", "/new"
    ),
    "prompt": words_of_an_open_question_are_refused,
    "busy-claude": a_busy_agent_is_left_alone("claude"),
    "busy-codex": a_busy_agent_is_left_alone("codex"),
    "busy-pi": a_busy_agent_is_left_alone("pi"),
    "draft-claude": a_draft_stays_as_it_is("claude"),
    "draft-codex": a_draft_stays_as_it_is("codex"),
    "queued-codex": a_queued_question_waits_for_the_draft,
    "draft-pi": a_draft_stays_as_it_is("pi"),
    "menu-claude": an_open_menu_gets_no_key("claude"),
    "menu-codex": an_open_menu_gets_no_key("codex"),
    "menu-pi": an_open_menu_gets_no_key("pi"),
    "editor-claude": an_open_editor_gets_no_text("claude"),
    "editor-codex": an_open_editor_gets_no_text("codex"),
    "editor-pi": an_open_editor_gets_no_text("pi"),
    "waiting-claude": the_user_of_the_helper_is_asked_first("claude"),
    "waiting-pi": the_user_of_the_helper_is_asked_first("pi"),
    "lines-pi": a_dialog_with_several_lines_gets_no_text,
    "wake-pi": an_extension_changes_no_answer,
    "dots-pi": a_name_with_a_dot_is_a_session_too,
    "browse": another_view_takes_no_message("codex", "esc back", "Escape", "Escape"),
    "search": another_view_takes_no_message("codex", "reverse-i-search:", "C-r"),
    "transcript": another_view_takes_no_message(
        "claude", "Showing detailed transcript", "C-o"
    ),
    "transcript-at-work": another_view_takes_no_message(
        "claude", "Showing detailed transcript", "C-o", at_work=True
    ),
    "no-screen": a_run_without_a_screen_gets_no_message,
    "stopped-claude": a_stopped_agent_gets_no_message("claude"),
    "stopped-codex": a_stopped_agent_gets_no_message("codex"),
    "stopped-pi": a_stopped_agent_gets_no_message("pi"),
    "reading": an_agent_ends_no_view_of_a_person,
    "scrolled-claude": a_scrolled_pane_gets_the_whole_message("claude"),
    "scrolled-codex": a_scrolled_pane_gets_the_whole_message("codex"),
    "scrolled-pi": a_scrolled_pane_gets_the_whole_message("pi"),
    "parts-claude": each_text_keeps_its_own_lines("claude"),
    "parts-codex": each_text_keeps_its_own_lines("codex"),
    "parts-pi": each_text_keeps_its_own_lines("pi"),
    "interrupted-claude": an_interrupted_agent_gives_no_answer("claude"),
    "interrupted-codex": an_interrupted_agent_gives_no_answer("codex"),
    "interrupted-pi": an_interrupted_agent_gives_no_answer("pi"),
    "broken-claude": a_broken_turn_gives_no_answer("claude"),
    "broken-codex": a_broken_turn_gives_no_answer("codex"),
    "broken-pi": a_broken_turn_gives_no_answer("pi"),
    "retried-pi": a_new_try_is_not_the_end,
    "closed": a_closed_agent_gives_no_answer,
    "late-claude": an_answer_outlives_its_session(
        "late claude", "claude", close_the_pane
    ),
    "late-codex": an_answer_outlives_its_session("late codex", "codex", close_the_pane),
    "late-pi": an_answer_outlives_its_session("late pi", "pi", close_the_pane),
    "late-clear": an_answer_outlives_its_session(
        "late clear", "claude", clear_the_session
    ),
    "late-new-pi": an_answer_outlives_its_session(
        "late new pi", "pi", start_a_new_session
    ),
    "compacted": a_full_context_does_not_end_the_task,
    "background": the_last_words_count,
    "mixed-claude": two_messages_in_one_turn_are_named("claude"),
    "mixed-codex": two_messages_in_one_turn_are_named("codex"),
    "mixed-pi": two_messages_in_one_turn_are_named("pi"),
    "characters-claude": every_character_arrives("claude"),
    "characters-codex": every_character_arrives("codex"),
    "characters-pi": every_character_arrives("pi", "pi"),
    "long-claude": a_long_message_arrives_whole("claude"),
    "long-codex": a_long_message_arrives_whole("codex"),
    "long-pi": a_long_message_arrives_whole("pi"),
    "new-claude": a_new_session_can_be_asked("claude"),
    "new-pi": a_new_session_can_be_asked("pi"),
    "note-claude": a_new_session_reads_that_it_can_ask("claude"),
    "note-codex": a_new_session_reads_that_it_can_ask("codex"),
    "first-claude": a_new_session_can_ask("claude"),
    "first-pi": a_new_session_can_ask("pi"),
    "named-claude": the_page_gives_a_new_name("claude", "/rename"),
    "named-codex": the_page_gives_a_new_name("codex", "/rename"),
    "named-pi": the_page_gives_a_new_name("pi", "/name"),
    "tokens": each_token_opens_its_own_part,
    "list": the_list_names_every_other_agent,
}


def a_failed_look_ends_nothing(rig):
    """tmux can need longer than the server waits, as on a Mac with too much work."""
    asker, helper = rig.pair("slow")
    task = sent(asker.ask(helper))
    helper.said(ANSWER)
    until("the end of the turn", helper.is_free)
    slow = rig.root / "slow"
    program = rig.root / "bin/tmux"
    program.write_text(
        f'#!/bin/sh\n[ -e {slow} ] && [ "$1" = list-panes ] && sleep 9\n'
        f'exec {shutil.which("tmux")} "$@"\n'
    )
    program.chmod(0o755)
    slow.touch()
    result = rig.run("task", task)
    assert result.returncode == 3 and "closed" not in result.stdout, result
    slow.unlink()
    until("the answer", lambda: f"done\n\n{ANSWER}" in rig.run("task", task).stdout)


def machines_that_do_not_answer_block_nobody(rig):
    """The addresses are reserved for examples, so no machine is there."""
    asker, helper = rig.pair("away")
    hosts = 'remotes = ["probe@192.0.2.1", "probe@192.0.2.2"]\n'
    rig.config.write_text(hosts + rig.config.read_text())
    until("the two machines", lambda: "192.0.2.2" in json.dumps(rig.call("/api/state")))
    started = time.time()
    task = sent(asker.ask(helper))
    helper.said(ANSWER)
    until("the answer", lambda: ANSWER in rig.run("task", task).stdout)
    assert time.time() - started < 12, time.time() - started


def a_restart_loses_no_open_message(rig):
    """The server dies, and the next one stops as for an update, while messages wait for a draft,
    for the user and for an answer. The last server goes on with each of them."""
    asker, waits = rig.pair("restart", "claude", "codex")
    works = rig.agent("pi", "restart works")
    careful = rig.agent("claude", "restart careful", LIMITED)
    asks = rig.agent("claude", "restart held")
    slow = Shell("sleep 12")
    works.on[QUESTION] = lambda turn: ANSWER if turn.results else slow
    draft = "Keep this draft"
    waits.type(draft)

    def ask(sender, helper, state):
        result = sender.ask(helper, QUESTION, "--request-id", "before")
        assert f" {state}\n" in result.stdout, result
        return result.stdout.split()[0]

    queued = ask(asker, waits, "queued")
    open_answer = asker.ask(works, QUESTION, "--no-queue").stdout.split()[0]
    works.got(QUESTION)
    held = ask(careful, asks, "held")
    saved = rig.state / "agent-messages.json"
    assert saved.stat().st_mode & 0o777 == 0o600, oct(saved.stat().st_mode)
    own = {address.rsplit("/", 1)[1] for address in (queued, open_answer, held)}

    def on_disk():
        # Other cases can leave a message that nobody answered.
        text = saved.read_text() if saved.exists() else '{"messages": []}'
        return own & {message["id"] for message in json.loads(text)["messages"]}

    assert on_disk() == own, saved.read_text()

    for end in (signal.SIGKILL, signal.SIGTERM):
        rig.server.send_signal(end)
        rig.server.wait(10)
        rig.start_server()
    # The same request gets the first message back, also from the new server.
    assert ask(asker, waits, "queued") == queued
    card = until("the held message", asks.held)[0]
    assert held.endswith(f"/{card['task']}") and card["text"] == QUESTION, card
    assert asks.decide(card, "release")[0] == 200
    asks.got(QUESTION)
    waits.key("Enter")
    sender = {SENDER[asker.kind]: asker.session}
    for address in (open_answer, queued):
        answer = rig.run("task", address, "--wait", env=sender)
        assert answer.stdout.startswith(f"done\n\n{ANSWER}"), answer
    for helper in (waits, works, asks):
        starts = {turn.said for turn in helper.model.turns if QUESTION in turn.said}
        assert len(starts) == 1, starts
    sender = {SENDER[careful.kind]: careful.session}
    until("the end", lambda: "done\n" in rig.run("task", held, env=sender).stdout)
    assert not on_disk(), saved.read_text()


def the_switch_closes_the_way(rig):
    rig.switch(False)
    # The server looks at its settings file every few seconds.
    until("the switch", lambda: "error off:" in rig.run("agents").stderr, 10)
    assert rig.run("agents").returncode == 1
    reply = rig.call("/api/a2a/agents", token="agent.token", headers={})[1]
    assert reply["error"]["details"][0]["reason"] == "OFF", reply
    assert NOTE not in rig.agent("claude", "off").model.last, "it still reads the note"


# Each of these changes the server for all the others, so they run alone at the end.
ALONE = {
    "restart": a_restart_loses_no_open_message,
    "slow": a_failed_look_ends_nothing,
    "away": machines_that_do_not_answer_block_nobody,
    "off": the_switch_closes_the_way,
}


def run(rig, name, check):
    before = len(rig.agents)
    started = time.time()
    try:
        check(rig)
        return name, "", time.time() - started
    except Exception as error:  # noqa: BLE001 - each case reports its own failure
        lines = [frame.line for frame in traceback.extract_tb(error.__traceback__)]
        prefix = name.split("-")[0]
        mine = [
            a
            for a in rig.agents[before:]
            if a.name.startswith((prefix, name.replace("-", " ")))
        ]
        screens = [f"--- {a.name}\n{last_words(a)}" for a in mine]
        report = "\n".join(
            [f"{type(error).__name__}: {error}", f"at: {lines[-1]}", *screens]
        )
        return name, report, time.time() - started


def last_words(agent):
    turns = agent.model.turns[-6:]
    heard = [
        f"  got {turn.said[-60:]!r}, results {turn.results[-1:]!r}" for turn in turns
    ]
    try:
        screen = agent.screen().rstrip().splitlines()[-25:]
    except AssertionError as error:
        screen = [f"no screen: {error}"]
    return "\n".join([*heard, *filter(str.strip, screen)])


def show(result):
    name, failure, seconds = result
    word, more = ("FAIL", f": {failure}") if failure else ("ok", "")
    print(f"{word:4}  {name} ({seconds:.0f} s){more}", flush=True)
    return bool(failure)


def main():
    names = sys.argv[2:] or [*CASES, *ALONE]
    unknown = [name for name in names if name not in CASES and name not in ALONE]
    if unknown:
        sys.exit(f"no such case: {', '.join(unknown)}")
    if not shutil.which("pi"):
        print("skip  the cases of Pi: it is not installed", flush=True)
        names = [name for name in names if "pi" not in name.split("-")]
    # A stopped probe must also end the clients that it started.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    rig = Rig(Path(sys.argv[1]).resolve())
    failed = False
    try:
        # Real clients are heavy, and some waits above measure real time.
        with ThreadPoolExecutor(max_workers=4) as pool:
            jobs = [
                pool.submit(run, rig, name, CASES[name])
                for name in names
                if name in CASES
            ]
            for job in as_completed(jobs):
                failed |= show(job.result())
        for name in filter(ALONE.get, names):
            failed |= show(run(rig, name, ALONE[name]))
    finally:
        rig.close()
    return failed


if __name__ == "__main__":
    sys.exit(main())
