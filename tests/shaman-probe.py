"""Exercise the owner switch, the report and cancellation in a disposable home.

Run python3 tests/shaman-probe.py target/debug/rc-troll after building the binary.
"""

import json
import os
from pathlib import Path
import runpy
import shlex
import subprocess
import sys
import tempfile
import time
from urllib.request import Request, urlopen

panel = runpy.run_path(str(Path(__file__).with_name("usage-panel-probe.py")))
terminal = runpy.run_path(str(Path(__file__).with_name("terminal-keyboard-probe.py")))

FAKE = """#!/bin/sh
case " $* " in
  *" --system-prompt "*)
    cat >> "$HOME/calls"
    echo >> "$HOME/calls"
    if [ -f "$HOME/pause" ]; then exec sleep 60; fi
    echo '{"result":"{\\"decision\\":\\"ask\\",\\"why\\":\\"The timing changed.\\",\\"question\\":\\"Does the test also fail in isolation?\\"}"}'
    ;;
  *) echo '[]' ;;
esac
"""

CHECK = """async page => {
  await page.goto("ORIGIN/#token=TOKEN");
  const settings = page.locator(".settings-btn:visible").first();
  await settings.click();
  const toggle = page.locator("#shaman-toggle");
  const target = page.locator("#shaman-targets input").first();
  try { await target.waitFor({timeout:8000}); }
  catch { throw Error(await page.locator("#settings-dialog").innerText()); }
  if (await toggle.isChecked()) throw Error("preview starts on");
  await target.check();
  await toggle.click();
  await page.waitForSelector('#shaman-toggle[aria-checked="true"]');
  await page.locator("#settings-done").click();
  await page.waitForFunction(async () => {
    const data = await (await fetch("/api/shaman")).json();
    return data.entries.some(e => e.question) || data.warning;
  }, null, { timeout:8000 });
  await page.setViewportSize({width:390,height:844});
  await page.reload();
  const menu = page.locator("#menu-btn");
  await page.waitForSelector("#threads > *", {state:"attached",timeout:8000});
  if (await menu.isVisible()) await menu.click();
  await page.locator(".side-foot .settings-btn").click();
  await page.waitForSelector('#shaman-toggle[aria-checked="true"]:enabled');
  await toggle.click();
  await page.waitForSelector('#shaman-toggle[aria-checked="false"]:enabled');
  await page.locator("#shaman-review summary").click();
  await page.getByText("Does the test also fail in isolation?").waitFor({timeout:3000});
  await page.getByRole("button", { name: "Useful" }).click();
  await page.waitForSelector('#shaman-report button[aria-pressed="true"]');
  if (await page.locator("#settings-dialog").evaluate(el => el.scrollWidth > el.clientWidth))
    throw Error("report overflows on a phone");
  return "switch and report passed";
}"""


def exercise(root, binary):
    home = root / "home"
    home.mkdir()
    tools = root / "bin"
    tools.mkdir()
    panel["install"](tools, "claude", FAKE)
    port = panel["free_port"]()
    config = root / "config.toml"
    state = home / ".local/state/rc-troll"
    config.write_text(
        f'version=1\n[agents]\ndiscovery_ttl=1\nstate_dir="{state}"\nclaude_bin="{tools / "claude"}"\n[server]\nport={port}\n[usage]\nproviders=[]\n'
    )
    env = dict(
        os.environ,
        HOME=str(home),
        TMUX_TMPDIR=str(root),
        PATH=f"{tools}:{os.environ['PATH']}",
    )
    for key in panel["ENV_KEYS"]:
        env.pop(key, None)

    def tmux(*args):
        return subprocess.check_output(["tmux", *args], env=env, text=True).strip()

    captured = root / "captured"
    pane, pid = tmux(
        "-f",
        "/dev/null",
        "new-session",
        "-dP",
        "-F",
        "#{pane_id} #{pane_pid}",
        f"stty raw -echo; exec cat > {shlex.quote(str(captured))}",
    ).split()
    session = f"shaman-{os.getpid()}"
    process = None
    try:
        meta = home / ".claude/sessions" / f"{pid}.json"
        meta.parent.mkdir(parents=True)
        row = dict(
            sessionId="probe",
            pid=int(pid),
            cwd=str(root),
            tmux=pane,
            status="idle",
            updatedAt=int(time.time() * 1000) - 3600000,
        )
        meta.write_text(json.dumps(row))
        transcript = home / ".claude/projects/test/probe.jsonl"
        transcript.parent.mkdir(parents=True)
        transcript.write_text(
            "".join(
                json.dumps(
                    {
                        "type": role,
                        "message": {"content": [{"type": "text", "text": text}]},
                    }
                )
                + "\n"
                for role, text in [
                    ("user", "Check the test."),
                    ("assistant", "The timing changed with load."),
                ]
            )
        )
        origin = f"http://127.0.0.1:{port}"
        process = subprocess.Popen(
            [binary, "serve", "--no-connect", "--config", config], env=env
        )
        token = panel["wait_for_token"](home)
        terminal["wait_for_pane"](origin, pane, process, token)
        assert panel["status"](origin, "", "/api/shaman")[0] == 401

        def api(**change):
            body = json.dumps(change).encode() if change else None
            req = Request(
                origin + "/api/shaman",
                data=body,
                headers={
                    "Authorization": f"Bearer {token}",
                    "Content-Type": "application/json",
                    "Origin": origin,
                },
            )
            with urlopen(req, timeout=8) as res:
                return json.load(res)

        calls = home / "calls"
        assert api()["run"] is None and not calls.exists()
        script = root / "check.js"
        script.write_text(CHECK.replace("ORIGIN", origin).replace("TOKEN", token))
        browser = panel["browser"]
        browser(root, session, "open")
        result = browser(root, session, "run-code", f"--filename={script}")
        assert "switch and report passed" in result
        saved = api()
        assert saved["run"] is None and saved["entries"][0]["feedback"] == "useful"
        target = saved["entries"][0]["target"]
        assert len(calls.read_text().splitlines()) == 1
        row["updatedAt"] += 600000
        meta.write_text(json.dumps(row))
        (home / "pause").touch()
        time.sleep(3)
        api(action="start", until=int(time.time() * 1000) + 60000, targets=[target])
        for _ in range(80):
            if len(calls.read_text().splitlines()) == 2:
                break
            time.sleep(0.1)
        assert len(calls.read_text().splitlines()) == 2, api()
        assert api(action="stop")["run"] is None
        api(action="start", until=int(time.time() * 1000) + 900, targets=[target])
        time.sleep(1.3)
        assert api()["run"] is None
        assert not api()["entries"][-1]["question"]
        assert len(calls.read_text().splitlines()) == 2
        assert not captured.read_bytes()
        print(
            "Switch, report, cancellation, deduplication, expiry and silent terminal passed."
        )
    finally:
        subprocess.run(
            ["playwright-cli", f"-s:{session}", "close"], cwd=root, capture_output=True
        )
        if process:
            process.terminate()
            process.wait(timeout=10)
        tmux("kill-server")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="shaman-", dir="/tmp") as folder:
        exercise(Path(folder), Path(sys.argv[1]).resolve())
