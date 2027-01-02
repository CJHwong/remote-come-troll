#!/usr/bin/env python3
"""Check the session list, the question panel, messages between agents and the page layout.

Run after `cargo build --bin rc-troll`:

    python3 tests/console-probe.py target/debug/rc-troll

Made-up sessions run in a private tmux server with a temporary home. It never starts
a real agent. question-probe.py answers the real clients.
"""

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "status_clear_probe", HERE / "status-clear-probe.py"
)
shared = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shared)

PROMPT = "Do you want to proceed?\\n > 1. Yes\\n   2. No\\n"
REPLY = """The split is ready. **Old clients keep working**, see `models.py`.

## What changes

- `accounts` keeps the name

```sql
SELECT name, owner, created_at, updated_at FROM accounts WHERE owner IS NOT NULL;
```

| Table | Rows |
|---|---|
| accounts | 40,000 |

| Pattern | Centre | Right | Day | Took | Plain | Machine | Recorder | Stream | Notes |
|:-|:-:|-:|---|---|---|---|---|---|---|
| `a|b` | yes | one | 2027-01-01 | 8m 40s | 0.20.1 | office | Current | Connected | This text is long enough to need a second line. |
| x \\| y | no | two | 2027-01-02 | 74s | 0.20.2 | | Missing | Retrying | Short. |

See `docs/notes.md`, `docs/notes.md:9`, `docs/report.html`, `docs/pic.svg`.
"""


def question(text, header, many, labels):
    options = [{"label": one, "description": f"About {one}"} for one in labels]
    return {
        "question": text,
        "header": header,
        "multiSelect": many,
        "options": options,
    }


QUESTIONS = [
    question(
        "Which `services` should it show?",
        "Services",
        True,
        ["Sign in", "Search", "Upload"],
    ),
    question(
        "How often should it update?", "Updates", False, ["Every minute", "Hourly"]
    ),
]


def message(role, *content, at="2099-01-01T10:00:00.000Z"):
    return {
        "type": role,
        "timestamp": at,
        "message": {"role": role, "content": list(content)},
    }


def tool(name, call, given):
    return {"type": "tool_use", "id": call, "name": name, "input": given}


def transcript(name):
    records = [
        message(
            "user",
            {"type": "text", "text": "Split the table, and keep old clients."},
            at="2099-01-01T10:00:00.000Z",
        ),
        message(
            "assistant",
            tool("Bash", "run-1", {"command": "pytest accounts"}),
            at="2099-01-01T10:02:00.000Z",
        ),
        message(
            "user",
            {"type": "tool_result", "tool_use_id": "run-1", "content": "ok"},
            at="2099-01-01T10:02:30.000Z",
        ),
        message(
            "assistant",
            {"type": "text", "text": REPLY},
            at="2099-01-01T10:05:00.000Z",
        ),
    ]
    if name == "asks":
        records.append(
            message(
                "assistant",
                tool("AskUserQuestion", "ask-1", {"questions": QUESTIONS}),
                at="2099-01-01T10:06:00.000Z",
            )
        )
    if name == "done-1":
        records.extend(
            [
                message(
                    "user",
                    {"type": "text", "text": "And check the tests."},
                    at="2099-01-01T11:00:00.000Z",
                ),
                message(
                    "assistant",
                    {"type": "text", "text": "Tests are green."},
                    at="2099-01-01T11:04:00.000Z",
                ),
            ]
        )
    return "".join(json.dumps(record) + "\n" for record in records)


# The name of a session, and the hook event that leaves it in its state.
SESSIONS = {
    "asks": {"event": "PermissionRequest", "tool": "AskUserQuestion"},
    "permission": {"event": "PermissionRequest", "tool": "Bash"},
    "busy": {"event": "UserPromptSubmit"},
    "failed": {"event": "StopFailure"},
    "needle": {"event": "SessionStart"},
    **{f"done-{number}": {"event": "Stop"} for number in range(10)},
}


# An HTML file that tries everything a file must not do, and says how far it came.
HOSTILE = """<!doctype html><title>Report</title><link rel="stylesheet" href="report.css"><style>h1 { color: rgb(1, 2, 3) }</style>
<h1>Report</h1><p id="said">scripts are off</p>
<p id="linked">Linked style</p>
<p id="more">Imported style</p>
<div id="bg">Picture back</div>
<div id="inline-bg" style="background-image: url('pic.svg')">Inline back</div>
<img id="local-pic" src="pic.svg" alt="Local picture">
<a id="out" href="https://example.invalid/click">out</a>
<img src="https://example.invalid/pixel.png">
<script>
const said = [];
const attempt = async (name, run) => {
  try { said.push(`${name}: ${await run() ?? "nothing"}`); } catch { said.push(`${name}: refused`); }
  document.querySelector("#said").textContent = said.join(", ");
};
(async () => {
  await attempt("page", () => parent.document.title);
  await attempt("cookie", () => document.cookie);
  await attempt("storage", () => localStorage.length);
  await attempt("server", async () => (await fetch("/api/state")).status);
  await attempt("internet", async () => (await fetch("https://example.invalid/")).status);
  await attempt("popup", () => { if (!open("/")) throw 0; return "opened"; });
  await attempt("top", () => { top.location = "https://example.invalid/top"; return "moved"; });
  if (window.PhoneBridge) window.PhoneBridge.postMessage("connection");
  document.querySelector("#said").textContent += ", end";
})();
</script>
"""
NOTES = (
    """# Limits

> Read this **first**.
> > A quote in a quote.

![The dot](pic.svg) and ![](missing.png)

See [the other page](other.md), `models.py`, [the code](../models.py) and [nothing](gone.md).

#### A small heading

"""
    + "A long line of notes.\n\n" * 60
)
FILES = {
    "docs/notes.md": NOTES,
    "docs/other.md": "# Other\n\nSee [the dot](pic.svg).\n",
    "docs/pic.svg": '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><circle cx="20" cy="20" r="18"/></svg>',
    "docs/report.css": '@import "report-more.css";\n#linked { color: rgb(4, 5, 6); }\n#bg { width: 10px; height: 10px; background-image: url("pic.svg"); }\n',
    "docs/report-more.css": "#more { color: rgb(7, 8, 9); }\n",
    "docs/report.html": HOSTILE,
    "models.py": "accounts = 1\n",
}


def start(tmux, home, log):
    projects = home / ".claude/projects/work"
    projects.mkdir(parents=True)
    records = home / ".claude/sessions"
    records.mkdir(parents=True)
    work = home / "gateway"
    work.mkdir()
    (work / "docs").mkdir()
    for name, text in FILES.items():
        (work / name).write_text(text)
    now = int(time.time())
    for name, event in SESSIONS.items():
        shown = f"printf '{PROMPT}'; exec sleep 300"
        info = tmux("new-session", "-dP", "-F", "#{pane_id} #{pane_pid}", shown)
        pane, pid = info.split()
        path = projects / f"{name}.jsonl"
        path.write_text(transcript(name))
        record = {
            "sessionId": name,
            "pid": int(pid),
            "cwd": str(work),
            "tmux": pane,
            "name": f"Fix the {name} and a long title after it",
        }
        (records / f"{pid}.json").write_text(json.dumps(record))
        line = {
            "v": 1,
            "session": name,
            "agent": "claude",
            "agent_pid": int(pid),
            "ts": now,
            "tmux": pane,
            "cwd": str(work),
            "transcript_path": str(path),
            "agent_home": str(home / ".claude"),
            **event,
        }
        with log.open("a") as stream:
            stream.write(json.dumps(line) + "\n")


def drive(root, origin, token, part):
    session = f"rct-console-{part}-{os.getpid()}"
    script = root / f"console-{part}.js"
    source = (HERE / "console-browser.js").read_text()
    for name, value in (("ORIGIN", origin), ("TOKEN", token), ("PART", part)):
        source = source.replace(name, value)
    script.write_text(source)
    try:
        started = time.monotonic()
        shared.browser(root, session, "open")
        result = shared.browser(root, session, "run-code", f"--filename={script}")
        passed = f"Console checks passed: {part}."
        assert passed in result, result
        print(f"{passed} {time.monotonic() - started:.0f} seconds.")
    finally:
        subprocess.run(
            ["playwright-cli", f"-s:{session}", "close"], cwd=root, capture_output=True
        )


def check(binary, root):
    home = root / "home"
    events = home / ".local/state/rc-troll/hosts"
    events.mkdir(parents=True)
    env = dict(os.environ, HOME=str(home), TMUX_TMPDIR=str(root))
    for key in shared.ENV_KEYS:
        env.pop(key, None)

    def tmux(*args):
        command = ["tmux", "-f", "/dev/null", *args]
        return subprocess.check_output(command, env=env, text=True).strip()

    port = shared.free_port()
    config = root / "config.toml"
    config.write_text(
        f"version=1\n[server]\nport={port}\n[usage]\nproviders=[]\n"
        '[[starter]]\nname="claude-local"\nlabel="Claude Code (Local)"\n'
        'runtime="claude"\nfunction="wrapped-claude"\nhosts=["Local"]\n'
        '[[starter]]\nname="codex-office"\nlabel="Codex (Office)"\n'
        'runtime="codex"\nfunction="codex-office"\nhosts=["office"]\n'
        '[[starter]]\nname="pi-shared"\nlabel="Pi Shared"\n'
        'runtime="pi"\ncommand="pi"\n'
    )
    server = None
    try:
        host = os.uname().nodename.removesuffix(".local")
        start(tmux, home, events / f"{host}-2099-01-01.jsonl")
        server = subprocess.Popen(
            [binary, "serve", "--no-connect", "--config", str(config)],
            env=env,
            stdout=subprocess.DEVNULL,
        )
        token = shared.wait_for_token(home)
        shared.wait_for_listener(port)
        for part in ("behaviour", "messages", "files", "looks"):
            drive(root, f"http://127.0.0.1:{port}", token, part)
    finally:
        if server:
            server.terminate()
            server.wait(timeout=10)
        subprocess.run(["tmux", "kill-server"], env=env, capture_output=True)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory(prefix="rct-console-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory))
