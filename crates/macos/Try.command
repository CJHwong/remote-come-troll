#!/bin/bash
set -eu
cd "$(dirname "$0")"
if [ "$#" -eq 0 ]; then
    ../../build.sh
    exec open -g "../../.build/Remote Come Troll.app"
fi
cargo build --manifest-path ../../Cargo.toml -p rc-troll --bin rc-troll --target-dir ../../target --release --locked
cargo build --manifest-path ../../Cargo.toml -p rc-troll-pipe --bin rc-troll-pipe --target-dir ../../target --release --locked
binary=../../target/release/rc-troll
case "${1-}" in
    --check)
        check_dir=$(mktemp -d /private/tmp/rc-troll-panel-check.XXXXXXXX)
        socket=$check_dir/check.sock
        export RC_TROLL_DIR=$check_dir RC_TROLL_CHECK_DIR=$check_dir
        export RC_TROLL_MEMORY=$check_dir/memory.json
        export RC_TROLL_BASE_MEMORY=$check_dir/base.json
        mkdir "$check_dir/hosts"
        # The server writes files this list does not name, such as owner.token. Clear the whole folder this run made.
        trap 'tmux -S "$socket" kill-server 2>/dev/null || true; find "$check_dir" -mindepth 1 -delete; rmdir "$check_dir"' EXIT
        tmux -S "$socket" -f /dev/null new-session -d -s check -n Initial -c "$check_dir"
        pane=$(tmux -S "$socket" new-window -dP -F '#{pane_id}' -t check -n Target -c "$check_dir")
        cat > "$check_dir/config.toml" <<EOF
[agents]
state_dir = "$check_dir"
claude_config_dirs = []
codex_home = "$check_dir/codex"
[connect]
pipe_identity = "$check_dir/dumbpipe.identity"
[routes.check-host]
tmux = ["tmux"]
EOF
        # An unread reply, because a click clears it. A permission prompt counts until it is answered.
        printf '{"session":"panel-check","source":"claude","event":"Stop","ts":%s,"cwd":"%s","tmux":"%s","tmux_socket":"%s"}\n' "$(date +%s)" "$check_dir" "$pane" "$socket" > "$check_dir/hosts/check-host-2000-01-01.jsonl"
        TMUX="$socket,0,0" "$binary" menu --check --config "$check_dir/config.toml"
        test "$(tmux -S "$socket" display-message -p -t check '#{pane_id}')" = "$pane"
        echo 'Verified selection on the private tmux server.'
        exit
        ;;
    --snapshot) exec "$binary" menu "$@" ;;
    *) echo "Usage: $0 [--check|--snapshot]" >&2; exit 2 ;;
esac
