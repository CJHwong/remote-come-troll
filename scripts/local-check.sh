#!/bin/bash
# Run a check in the pre-push hook, then post its result to GitHub as a commit
# status, so branch protection can require a check that ran on this Mac.
#
#   bash scripts/local-check.sh <context> <command...>
#
# Hosted macOS runners are often unavailable, and a required hosted job then
# blocks every merge although the same check already passed here before the
# push. The status names the pushed commit, so it only counts when the tested
# files are that commit: a dirty tree or a push of another commit posts nothing.
#
# GitHub accepts a status only for a commit it has, and this hook runs before the
# upload. A detached poster waits for the commit to arrive, then posts. Its log
# is .git/local-check.log. LOCAL_CHECK_FOREGROUND=1 runs it before exiting.
set -euo pipefail

if [ "$#" -lt 2 ]; then
    echo "usage: local-check.sh <context> <command...>" >&2
    exit 2
fi
context="$1"
shift

# Git exports GIT_DIR and its siblings to hooks. A test that runs git in a
# scratch repository would then write to this one: its config, its branch,
# even its remote. Drop them, so git finds the repository from the directory.
# shellcheck disable=SC2046
unset $(git rev-parse --local-env-vars)

"$@"

sha="${PRE_COMMIT_TO_REF:-}"
remote="${PRE_COMMIT_REMOTE_URL:-}"
skip() {
    echo "local-check: $1, so the $context status was not posted." >&2
    exit 0
}

[ -n "$sha" ] || skip "no pushed commit was named"
[ "$sha" = "$(git rev-parse HEAD)" ] || skip "the pushed commit is not the tested HEAD"
# An untracked source file builds here and is missing from the pushed commit.
[ -z "$(git status --porcelain --untracked-files=normal)" ] || skip "the tree has uncommitted or untracked files"
[[ "$remote" =~ github\.com[:/]([^/]+)/([^/]+)$ ]] || skip "the remote is not on GitHub"
repo="${BASH_REMATCH[1]}/${BASH_REMATCH[2]%.git}"
command -v gh >/dev/null || skip "gh is not installed"

description="Passed before push: $*"
post() {
    local waited=0 limit="${LOCAL_CHECK_WAIT_SECONDS:-900}"
    until gh api "repos/$repo/commits/$sha" --silent 2>/dev/null; do
        if [ "$waited" -ge "$limit" ]; then
            echo "$(date -u +%FT%TZ) $repo $sha: the commit never reached GitHub"
            return 1
        fi
        sleep 5
        waited=$((waited + 5))
    done
    gh api "repos/$repo/statuses/$sha" --silent \
        -f state=success -f context="$context" -f description="${description:0:140}"
    echo "$(date -u +%FT%TZ) $repo $sha: posted $context"
}

log="$(git rev-parse --git-dir)/local-check.log"
if [ "${LOCAL_CHECK_FOREGROUND:-}" = 1 ]; then
    post >>"$log" 2>&1
else
    nohup bash -c "$(declare -f post); repo='$repo' sha='$sha' context='$context' \
        description='${description//\'/}' post" >>"$log" 2>&1 &
    disown
    echo "local-check: $context passes; its status posts once GitHub has $sha." >&2
fi
