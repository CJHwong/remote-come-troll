#!/bin/bash
# Unit tests for the model and the reader, then a full app build.
# The real-agent gate is separate: python3 tests/live-probe.py
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --manifest-path "$HERE/Cargo.toml" --locked -p rc-troll --bin rc-troll --target-dir "$HERE/target"
export RC_TROLL_TEST_BINARY="$HERE/target/debug/rc-troll"

# What the hook writes, driven with a payload instead of an agent. A subagent tool
# call must leave no record: those were most of the file on a busy machine and the
# panel drops them anyway. A subagent start must leave one, because that is what
# keeps its parent's row fresh, and a parent event must still land.
PROBE="$(mktemp -d)"
mkdir -p "$PROBE/hosts"
printf '%s' '{"hook_event_name":"PreToolUse","session_id":"p1","agent_id":"a1","cwd":"/w","tool_name":"Bash"}' \
    | RC_TROLL_DIR="$PROBE" AGENT_HOOK_AGENT_PID=1 "$RC_TROLL_TEST_BINARY" hook claude
if [ -n "$(ls -A "$PROBE/hosts" 2>/dev/null)" ]; then
    echo "  FAIL: the hook wrote a record for a subagent tool call"
    rm -r "$PROBE"
    exit 1
fi
printf '%s' '{"hook_event_name":"SubagentStart","session_id":"p1","agent_id":"a1","cwd":"/w"}' \
    | RC_TROLL_DIR="$PROBE" AGENT_HOOK_AGENT_PID=1 "$RC_TROLL_TEST_BINARY" hook claude
printf '%s' '{"hook_event_name":"SessionStart","session_id":"p1","cwd":"/w","session_title":"Builder Workshop"}' \
    | RC_TROLL_DIR="$PROBE" AGENT_HOOK_AGENT_PID=1 "$RC_TROLL_TEST_BINARY" hook claude
printf '%s' '{"hook_event_name":"PreToolUse","session_id":"p1","cwd":"/w","tool_name":"Bash"}' \
    | RC_TROLL_DIR="$PROBE" AGENT_HOOK_AGENT_PID=1 "$RC_TROLL_TEST_BINARY" hook claude
grep -q '"title":"Builder Workshop"' "$PROBE"/hosts/*.jsonl 2>/dev/null || {
    echo "  FAIL: the hook dropped the name Claude Code gives the session"
    exit 1
}
grep -q '"event":"SubagentStart"' "$PROBE"/hosts/*.jsonl 2>/dev/null || {
    echo "  FAIL: the hook dropped a subagent start"
    rm -r "$PROBE"
    exit 1
}
grep -q '"session":"p1"' "$PROBE"/hosts/*.jsonl 2>/dev/null || {
    echo "  FAIL: the hook dropped a parent event"
    rm -r "$PROBE"
    exit 1
}
awk 'END { exit !(NR == 3) }' "$PROBE"/hosts/*.jsonl || {
    echo "  FAIL: expected three records, a session start, a subagent start and a parent event"
    rm -r "$PROBE"
    exit 1
}
echo "  hook: names its session, keeps a subagent start, drops a subagent tool call"
rm -r "$PROBE"

# The tty rides on the ps call that already reads agent_start, and it is the exact
# handle a click uses to find its tab. A process with no terminal must record no
# tty at all: "??" would travel into the record and match nothing, or worse, match
# a tab whose read failed.
PROBE="$(mktemp -d)"
mkdir -p "$PROBE/hosts"
printf '%s' '{"hook_event_name":"SessionStart","session_id":"t1","cwd":"/w"}' \
    | RC_TROLL_DIR="$PROBE" AGENT_HOOK_AGENT_PID=1 "$RC_TROLL_TEST_BINARY" hook claude
grep -q '"tty":null' "$PROBE"/hosts/*.jsonl 2>/dev/null || {
    echo "  FAIL: a process with no terminal recorded a tty"
    cat "$PROBE"/hosts/*.jsonl
    rm -r "$PROBE"
    exit 1
}
# The other half needs a process with a terminal, so the test starts its own on a
# new pseudo terminal. Borrowing the first process with a tty raced: a short-lived
# one, such as a polling ssh, could exit between the ps that chose it and the ps
# in the hook, and the hook then rightly recorded no tty. Measured at 24 of 150.
# Owning the process also runs this half where no terminal is open.
TTY_PIDFILE="$PROBE/tty-holder.pid"
# shellcheck disable=SC2016 # $$ must expand in the child shell, not here.
script -q /dev/null /bin/sh -c 'echo $$ > "$0"; exec sleep 30' "$TTY_PIDFILE" \
    </dev/null >/dev/null 2>&1 &
TTY_SCRIPT=$!
for _ in $(seq 100); do
    [ -s "$TTY_PIDFILE" ] && break
    sleep 0.05
done
WITH_TTY=$(cat "$TTY_PIDFILE" 2>/dev/null || true)
EXPECTED_TTY=$(ps -o tty= -p "${WITH_TTY:-0}" 2>/dev/null | tr -d ' ' || true)
stop_tty_holder() {
    kill "$TTY_SCRIPT" ${WITH_TTY:+"$WITH_TTY"} 2>/dev/null || true
    wait "$TTY_SCRIPT" 2>/dev/null || true
}
case "$EXPECTED_TTY" in
    ''|'??')
        echo "  FAIL: could not start a process on its own pseudo terminal"
        stop_tty_holder
        rm -r "$PROBE"
        exit 1
        ;;
esac
printf '%s' '{"hook_event_name":"SessionStart","session_id":"t2","cwd":"/w"}' \
    | RC_TROLL_DIR="$PROBE" AGENT_HOOK_AGENT_PID="$WITH_TTY" "$RC_TROLL_TEST_BINARY" hook claude
stop_tty_holder
grep -q "\"tty\":\"/dev/$EXPECTED_TTY\"" "$PROBE"/hosts/*.jsonl 2>/dev/null || {
    echo "  FAIL: a process on /dev/$EXPECTED_TTY did not record that tty"
    cat "$PROBE"/hosts/*.jsonl
    rm -r "$PROBE"
    exit 1
}
echo "  hook: records the tty of a session that has one, and none when it does not"
rm -r "$PROBE"
echo

python3 -m unittest discover -s "$HERE/tests" -p 'test_*.py'
cargo test --locked --manifest-path "$HERE/crates/tmux/Cargo.toml" --lib --quiet
cargo test --locked --manifest-path "$HERE/crates/tmux/Cargo.toml" --test remote_install --quiet
if command -v tmux >/dev/null 2>&1; then
    python3 "$HERE/tests/new-session-probe.py" "$RC_TROLL_TEST_BINARY"
    # These pty tests measure wall time. Concurrent tmux servers and renderers
    # compete for the same runner and distort the prefix and drag measurements.
    # Measure the optimized executable that users run, including process startup.
    cargo test --release --locked --manifest-path "$HERE/crates/tmux/Cargo.toml" --test native --quiet -- --test-threads=1
else
    echo "SKIP: terminal integration checks require tmux"
fi

echo
cargo test --locked --manifest-path "$HERE/Cargo.toml" --workspace --exclude rc-troll-tmux
echo "checking the widget faces"
"$HERE/scripts/widget-build.sh" --check
echo "building the app"
"$HERE/build.sh"

# Exercise a *deployed* copy from the signed app. A binary extracted from
# Contents/MacOS can pass all the in-tree tests yet be killed outside its bundle.
python3 - "$HERE/.build/Remote Come Troll.app" <<'PY'
import json, os, subprocess, sys, tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as temp:
    home = Path(temp)
    env = dict(HOME=temp, PATH="/usr/bin:/bin:/usr/sbin:/sbin")
    app = Path(sys.argv[1]) / "Contents"
    assert not list(app.rglob("*.py")), "unexpected Python runtime in signed app"
    report = json.loads(subprocess.check_output(
        [app / "MacOS/rc-troll", "setup", "--apply", "--json"], env=env, cwd=home))
    assert all(report[k] for k in ("marketplace", "runtime", "stream"))
    state = home / ".local/state/rc-troll"
    binary = state / "bin/rc-troll"
    assert binary.read_bytes() == (app / "Helpers/rc-troll-deploy").read_bytes()
    subprocess.run(["codesign", "--verify", "--strict", binary], check=True)
    subprocess.run([binary, "hook", "auto"], input=b'{"hook_event_name":"Stop","session_id":"test"}',
                   env=env, cwd=home, check=True, stdout=subprocess.PIPE)
    assert list((state / "hosts").glob("*.jsonl"))
    print("Verified standalone signature and native hook from the signed app.")
PY
