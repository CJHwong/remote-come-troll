#!/bin/sh
# Print the Homebrew cask for one release of the macOS app.
#
#   homebrew-cask.sh VERSION SHA256 [URL]
#
# The release job writes it to Casks/remote-come-troll.rb in CJHwong/homebrew-tap.
# URL defaults to the release asset; a local test passes a file:// URL.
set -eu

if [ $# -lt 2 ]; then
    echo "usage: homebrew-cask.sh VERSION SHA256 [URL]" >&2
    exit 2
fi
version=$1
sha256=$2
url=${3:-"https://github.com/CJHwong/remote-come-troll/releases/download/v#{version}/remote-come-troll-#{version}-macos-universal.dmg"}

cat <<EOF
cask "remote-come-troll" do
  version "$version"
  sha256 "$sha256"

  url "$url"
  name "Remote Come Troll"
  desc "See which Claude Code and Codex sessions need you across machines"
  homepage "https://github.com/CJHwong/remote-come-troll"

  depends_on macos: :sonoma

  app "Remote Come Troll.app"
  # The helper is the same program signed for standalone use, so setup deploys
  # a copy that does not reference the bundle's Info.plist.
  binary "#{appdir}/Remote Come Troll.app/Contents/Helpers/rc-troll-deploy",
         target: "rc-troll"

  # A release can be signed without notarization, so Gatekeeper can refuse the
  # app while it carries the download mark. Installing from this tap is the
  # trust decision.
  postflight_steps do
    run "/usr/bin/xattr",
        args:           ["-dr", "com.apple.quarantine", "{{appdir}}/Remote Come Troll.app"],
        writable_paths: ["Remote Come Troll.app"],
        writable_base:  :appdir
  end

  zap trash: [
    "~/.config/rc-troll",
    "~/.config/remote-come-troll",
    "~/.local/state/rc-troll",
    "~/.local/state/rc-troll-tmux",
  ]
end
EOF
