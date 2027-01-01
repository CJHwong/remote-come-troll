#!/bin/bash
# Release one version: bump, pull request, checks, merge, tag, DMG, Homebrew tap.
#
#   bash scripts/ship.sh X.Y.Z [--yes] [--upgrade] [--upgrade-host HOST]...
#
# It asks once before the tag, because a pushed tag and a published DMG are final.
#   --yes                 do not ask
#   --upgrade             then upgrade and relaunch the app on this Mac
#   --upgrade-host HOST   then update the rc-troll runtime on HOST over SSH; repeatable
#
# After a failure, fix the cause and run the same command again. Each stage first
# looks at GitHub for its own result, so finished stages are not repeated.
# docs/releasing.md explains the steps and the signing.
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"
cd "$HERE"
REPO="CJHwong/remote-come-troll"
TAP="CJHwong/homebrew-tap"
APP=".build/Remote Come Troll.app"
INSTALLED="/Applications/Remote Come Troll.app"
CHECK_ROUNDS="${SHIP_CHECK_ROUNDS:-180}"
CHECK_PAUSE="${SHIP_CHECK_PAUSE:-20}"
WORK=""
START=""

stop() { echo "ship: $1" >&2; exit 1; }
step() { printf '\n== %s\n' "$1"; }

finish() {
    if [ -n "$WORK" ]; then /bin/rm -rf "$WORK"; fi
    if [ -n "$START" ]; then git checkout --quiet "$START" || echo "ship: still on $(git rev-parse --short HEAD)" >&2; fi
}

confirm() {
    [ "$YES" = 0 ] || return 0
    [ -t 0 ] || stop "no terminal to ask on. Pass --yes to publish without a question."
    local answer
    read -r -p "$1 [y/N] " answer
    [ "$answer" = y ] || stop "stopped before the tag. Nothing was published."
}

signing_identity() {
    if [ -n "${CODESIGN_IDENTITY:-}" ]; then echo "$CODESIGN_IDENTITY"; return; fi
    security find-identity -v -p codesigning | sed -n 's/.*"\(Apple Development: .*\)"/\1/p' | head -1
}

version_on_main() { git show origin/main:Cargo.toml | sed -n 's/^version = "\(.*\)"/\1/p' | head -1; }
tag_exists() { [ -n "$(git ls-remote --tags origin "refs/tags/v$VERSION")" ]; }
published() { gh release view "remote-come-troll-v$VERSION" -R "$TAP" >/dev/null 2>&1; }
open_pull_request() {
    gh pr list -R "$REPO" --head "$BRANCH" --state open --json number --jq '.[0].number // empty'
}

# A check that GitHub has not registered yet is absent from the list, so compare
# against the names that branch protection requires.
wait_for_checks() {
    local number="$1" required states name missing
    required=$(gh api "repos/$REPO/branches/main/protection/required_status_checks" --jq '.contexts[]')
    [ -n "$required" ] || stop "main requires no checks, so nothing proves this release."
    for _ in $(seq "$CHECK_ROUNDS"); do
        states=$(gh pr checks "$number" -R "$REPO" --json name,bucket --jq '.[] | "\(.bucket) \(.name)"' || true)
        missing=""
        while read -r name; do
            if grep -qxE "(fail|cancel) $name" <<<"$states"; then stop "$name failed on pull request #$number."; fi
            grep -qxF "pass $name" <<<"$states" || missing="$missing $name"
        done <<<"$required"
        [ -n "$missing" ] || return 0
        sleep "$CHECK_PAUSE"
    done
    stop "these checks did not finish on pull request #$number:$missing"
}

prepare() {
    local number current
    current=$(version_on_main)
    [ "$(printf '%s\n%s\n' "$current" "$VERSION" | sort -V | tail -1)" = "$VERSION" ] ||
        stop "$VERSION is older than $current on main."
    number=$(open_pull_request)
    if [ -z "$number" ]; then
        step "Prepare $VERSION"
        git switch --quiet -C "$BRANCH" origin/main
        bash scripts/bump-version.sh "$VERSION"
        git commit --quiet --all -m "chore(release): prepare $VERSION" -m "[why]
Ship the changes listed under $VERSION in the changelog.

[how]
Set the version with scripts/bump-version.sh."
        git push --force-with-lease origin "$BRANCH"
        gh pr create -R "$REPO" --base main --head "$BRANCH" --title "chore(release): prepare $VERSION" \
            --body "Release $VERSION. The changelog lists the changes. Made by \`scripts/ship.sh\`."
        number=$(open_pull_request)
    fi
    step "Wait for the checks on pull request #$number"
    wait_for_checks "$number"
    gh pr merge "$number" -R "$REPO" --squash
    git fetch --quiet origin main
    [ "$(version_on_main)" = "$VERSION" ] || stop "main does not carry $VERSION after the merge."
}

tag_release() {
    local commit
    # main can have moved on since the release commit, so tag the commit that set the version.
    commit=$(git log -1 --format=%H -G"^version = \"$VERSION\"" origin/main -- Cargo.toml)
    step "Tag $VERSION"
    git log -1 --format='%h %s' "$commit"
    confirm "Tag this commit, then build and publish $VERSION?"
    git tag -f -a "v$VERSION" -m "Remote Come Troll $VERSION" "$commit"
    git push origin "v$VERSION"
}

# lipo on macOS 27 refuses more than one architecture in one call.
is_universal() { lipo "$1" -verify_arch arm64 && lipo "$1" -verify_arch x86_64; }

build() {
    local identity out name binary
    identity=$(signing_identity)
    [ -n "$identity" ] || stop "no Apple Development identity. Set CODESIGN_IDENTITY."
    step "Build $VERSION"
    git fetch --quiet origin tag "v$VERSION"
    git switch --quiet --detach "v$VERSION"
    bash scripts/check-release.sh "v$VERSION" >/dev/null
    CODESIGN_IDENTITY="$identity" bash scripts/release.sh

    [ "$(plutil -extract CFBundleShortVersionString raw "$APP/Contents/Info.plist")" = "$VERSION" ] ||
        stop "the app does not carry $VERSION."
    for binary in MacOS/rc-troll MacOS/rc-troll-pipe Helpers/rc-troll-deploy \
        PlugIns/RcTrollUsage.appex/Contents/MacOS/RcTrollUsage Frameworks/libRcTrollWidgets.dylib; do
        is_universal "$APP/Contents/$binary" || stop "$binary is missing or not universal."
    done
    codesign --verify --deep --strict "$APP"

    step "Publish $VERSION"
    out="$WORK/upload"
    name="remote-come-troll-$VERSION-macos-universal.dmg"
    mkdir "$out"
    cp ".build/Remote Come Troll $VERSION.dmg" "$out/$name"
    codesign --verify --strict "$out/$name"
    (cd "$out" && shasum -a 256 "$name" > SHA256SUMS)
    gh release create "remote-come-troll-v$VERSION" -R "$TAP" --target main \
        --title "Remote Come Troll $VERSION (personal tap)" \
        --notes "Personal tap build. Universal, signed with \"${identity%%:*}\", not notarized. The cask removes the quarantine attribute. Source: $REPO v$VERSION." \
        "$out/$name" "$out/SHA256SUMS"
}

update_cask() {
    local sha other cask="$WORK/tap/Casks/remote-come-troll.rb"
    step "Update the cask"
    mkdir "$WORK/download"
    gh release download "remote-come-troll-v$VERSION" -R "$TAP" -D "$WORK/download"
    (cd "$WORK/download" && shasum -a 256 -c SHA256SUMS)
    sha=$(awk '{print $1}' "$WORK/download/SHA256SUMS")
    gh repo clone "$TAP" "$WORK/tap" -- --quiet --depth 1
    # shellcheck disable=SC2016 # Homebrew expands #{version}, not this shell.
    sh scripts/homebrew-cask.sh "$VERSION" "$sha" \
        'https://github.com/CJHwong/homebrew-tap/releases/download/remote-come-troll-v#{version}/remote-come-troll-#{version}-macos-universal.dmg' \
        > "$cask"
    if git -C "$WORK/tap" diff --quiet; then echo "The cask is current."; return; fi
    git -C "$WORK/tap" --no-pager diff
    other=$(git -C "$WORK/tap" diff -U0 | grep -E '^[+-] ' | grep -vE '^[+-]  (version|sha256) "' || true)
    if [ -n "$other" ]; then
        stop "the cask changes more than its version and checksum. Review it and push it by hand."
    fi
    git -C "$WORK/tap" commit --quiet --all -m "chore(remote-come-troll): update to $VERSION"
    git -C "$WORK/tap" push --quiet
}

running_app() { pgrep -f "^$INSTALLED/Contents/MacOS/rc-troll( |\$)"; }

upgrade_mac() {
    step "Upgrade this Mac"
    osascript -e 'tell application "Remote Come Troll" to quit' || true
    for _ in $(seq 50); do running_app >/dev/null || break; sleep 0.2; done
    if running_app >/dev/null; then stop "the app did not quit. Quit it, then run this again."; fi
    brew update --quiet
    brew upgrade --cask remote-come-troll
    rc-troll setup --component update --apply
    # A plain `open` hands this shell's variables to the app. Run from an agent,
    # the app would then read plan usage from that agent's profile.
    env -i HOME="$HOME" USER="$USER" LOGNAME="$USER" SHELL="$SHELL" TMPDIR="${TMPDIR:-/tmp}" \
        LANG="${LANG:-en_US.UTF-8}" PATH=/usr/bin:/bin:/usr/sbin:/sbin /usr/bin/open "$INSTALLED"
    [ "$(plutil -extract CFBundleShortVersionString raw "$INSTALLED/Contents/Info.plist")" = "$VERSION" ] ||
        stop "the installed app is not $VERSION."
}

upgrade_host() {
    step "Update $1"
    rc-troll setup --remote "$1" --component update --apply
}

main() {
    local host
    [ "$(version_on_main)" = "$VERSION" ] || tag_exists || prepare
    tag_exists || tag_release
    published || build
    update_cask
    if [ "$UPGRADE" = 1 ]; then upgrade_mac; fi
    for host in ${HOSTS[@]+"${HOSTS[@]}"}; do upgrade_host "$host"; done
    step "Released $VERSION"
    echo "https://github.com/$TAP/releases/tag/remote-come-troll-v$VERSION"
}

VERSION="" YES=0 UPGRADE=0 HOSTS=()
while [ $# -gt 0 ]; do
    case "$1" in
        --yes) YES=1 ;;
        --upgrade) UPGRADE=1 ;;
        --upgrade-host) [ $# -gt 1 ] || stop "--upgrade-host needs a host."; HOSTS+=("$2"); shift ;;
        -*) stop "unknown option $1" ;;
        *) [ -z "$VERSION" ] || stop "one version only."; VERSION="$1" ;;
    esac
    shift
done
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || stop "usage: ship.sh X.Y.Z [--yes] [--upgrade] [--upgrade-host HOST]..."
BRANCH="chore/release-$VERSION"
[ -z "$(git status --porcelain)" ] || stop "the checkout has uncommitted or untracked files."
START=$(git symbolic-ref --quiet --short HEAD || git rev-parse HEAD)
WORK=$(mktemp -d)
trap finish EXIT
git fetch --quiet origin main
main
