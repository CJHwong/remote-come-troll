# Release Remote Come Troll

## Current state

Releases are manual. The Release workflow is disabled.

| Item | State |
| --- | --- |
| Where users install from | The Homebrew cask `CJHwong/tap/remote-come-troll`. |
| Where the DMG lives | A release named `remote-come-troll-vX.Y.Z` in the `CJHwong/homebrew-tap` repository. |
| Releases in this repository | None. The old `v0.1.0` to `v0.1.7` releases were deleted on 2026-12-16. Their tags remain. |
| Release workflow (`.github/workflows/release.yml`) | Disabled on 2026-12-16 with `gh workflow disable release.yml`. This is a GitHub setting, not a file change. |
| Signing | An Apple Development certificate on the maintainer's Mac. No Developer ID. No notarization. |
| Android | No APK is published. Phone users build or sideload the app. |

To check the workflow state, run `gh workflow list --all`. To turn it back on, run `gh workflow enable release.yml`. Enable it only after you add the secrets in [Restore the CI release](#restore-the-ci-release).

## History

All times are UTC.

| When | What happened |
| --- | --- |
| 2026-12-12 22:51 | A manual rehearsal of the Release workflow on `main` passed ([run 49036722517](https://github.com/CJHwong/remote-come-troll/actions/runs/49036722517)). A rehearsal never signs or publishes. This is the only Release run that passed. |
| 2026-12-13 | Tags `v0.1.0` to `v0.1.7` were pushed. Each tag run failed in `preflight` with "Incomplete MAC signing configuration", because the signing secrets are missing. The `v0.1.x` releases in this repository were created by hand, each with only a DMG and `SHA256SUMS`. |
| 2026-12-14 | The 0.2.0 DMG was uploaded by hand to the tap release `remote-come-troll-v0.2.0`. The cask moved to the tap release URL. The `v0.2.0` tag run failed in `preflight`. |
| 2026-12-15 | 0.2.1 shipped the same way. The `v0.2.1` tag run failed in `preflight`. |
| 2026-12-16 | The Release workflow was disabled. The eight `v0.1.x` releases in this repository were deleted, because nothing pointed to them and they made `v0.1.7` look current. |

Why the manual path exists:

- The repository has one secret, `HOMEBREW_TAP_KEY`. The Release workflow needs the macOS and Android signing secrets in the table below. Without them, `preflight` stops every tag run.
- `scripts/release.sh` refuses any identity except "Developer ID Application". The maintainer's Mac has only an Apple Development identity, so the script cannot run there.
- The manual build repeats `scripts/release.sh` with the Apple Development identity and without notarization. Gatekeeper refuses such an app while it carries the download mark. The cask removes the quarantine attribute after install, so installing from the tap is the trust decision.

## Publish a release by hand

Run these steps on the maintainer's Mac. The Mac needs an Apple Development identity in the login keychain, both Rust targets (`aarch64-apple-darwin` and `x86_64-apple-darwin`), and `gh` signed in with write access to both repositories.

### 1. Prepare the version

1. On a branch, set the version in every place that carries it:
   - `Cargo.toml`: the workspace version and the path dependency versions.
   - `crates/config/Cargo.toml`, `crates/macos/Cargo.toml`, `crates/server/Cargo.toml`, `crates/tmux/Cargo.toml`: the path dependency versions. `grep -l 'path = "../' crates/*/Cargo.toml` lists every crate that has one.
   - `apps/phone/pubspec.yaml`: `X.Y.Z+N`. Increment the build number `N`.
   - `plugins/remote-come-troll/.claude-plugin/plugin.json` and `plugins/remote-come-troll/package.json`: `version`. Pi reads the second one, and a test compares them.
2. Run `cargo update --workspace` to refresh `Cargo.lock`.
3. Move the `[Unreleased]` entries in `CHANGELOG.md` under a new `[X.Y.Z] - YYYY-MM-DD` heading.
4. Run `bash scripts/check-release.sh vX.Y.Z`. It prints the version when the Rust and Android versions match the tag.
5. Merge the branch through a pull request, so `Project checks` passes on it.

### 2. Tag the release commit

1. Check out the merged commit on `main`.
2. Run `git tag -a vX.Y.Z -m "Remote Come Troll X.Y.Z"` and `git push origin vX.Y.Z`. While the workflow is disabled, the push starts no run.

### 3. Build and sign the DMG

Run this from the repository root, on the tagged commit. It does what `scripts/release.sh` does, with the Apple Development identity and no notarization.

```sh
set -euo pipefail
VERSION=$(bash scripts/check-release.sh)
[ "$(git describe --exact-match --tags HEAD)" = "v$VERSION" ] || { echo "HEAD is not tagged v$VERSION" >&2; exit 1; }
ID="$(security find-identity -v -p codesigning | sed -n 's/.*"\(Apple Development:.*\)"/\1/p' | head -1)"
[ -n "$ID" ] || { echo "no Apple Development identity" >&2; exit 1; }

for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release --locked --target "$target" -p rc-troll --bin rc-troll
    cargo build --release --locked --target "$target" -p rc-troll-pipe --bin rc-troll-pipe
done

mkdir -p .build/universal
lipo -create target/{aarch64,x86_64}-apple-darwin/release/rc-troll -output .build/universal/rc-troll
lipo -create target/{aarch64,x86_64}-apple-darwin/release/rc-troll-pipe -output .build/universal/rc-troll-pipe

APP=".build/Remote Come Troll.app"
scripts/app-bundle.sh "$APP" "$VERSION" .build/universal/rc-troll .build/universal/rc-troll-pipe "$ID" 1

DMG=".build/Remote Come Troll $VERSION.dmg"
scripts/make-dmg.sh "$APP" "Remote Come Troll $VERSION" "$DMG"
codesign --force --sign "$ID" --timestamp "$DMG"

OUT=".build/release-$VERSION"
mkdir -p "$OUT"
cp "$DMG" "$OUT/remote-come-troll-$VERSION-macos-universal.dmg"
(cd "$OUT" && shasum -a 256 "remote-come-troll-$VERSION-macos-universal.dmg" > SHA256SUMS)
```

Keep the output under `.build/`, which git ignores. A `dist/` folder is not ignored.

Check the result before you publish:

1. `plutil -extract CFBundleShortVersionString raw ".build/Remote Come Troll.app/Contents/Info.plist"` prints the version.
2. `lipo -archs` on `rc-troll`, `rc-troll-pipe`, `Contents/Helpers/rc-troll-deploy`, `Contents/PlugIns/RcTrollUsage.appex/Contents/MacOS/RcTrollUsage` and `Contents/Frameworks/libRcTrollWidgets.dylib` in the app prints `x86_64 arm64`. The last two exist only when the identity has a team id. The bundle script prints a line when it builds without them.
3. `codesign --verify --deep --strict` passes on the app, and `codesign --verify --strict` passes on the DMG.
4. `(cd .build/release-$VERSION && shasum -a 256 -c SHA256SUMS)` passes.

### 4. Publish to the tap

1. Create the tap release from the output folder:

   ```sh
   cd .build/release-$VERSION
   gh release create "remote-come-troll-v$VERSION" -R CJHwong/homebrew-tap --target main \
     --title "Remote Come Troll $VERSION (personal tap)" \
     --notes "Personal tap build. Universal, signed with an Apple Development certificate, not notarized. The cask removes the quarantine attribute. Source: CJHwong/remote-come-troll vX.Y.Z." \
     "remote-come-troll-$VERSION-macos-universal.dmg" SHA256SUMS
   ```

2. Download both files to an empty folder and run `shasum -a 256 -c SHA256SUMS`.
3. Write the cask. Pass the tap URL as the third argument, because the script's default URL points to this repository's releases:

   ```sh
   sh scripts/homebrew-cask.sh "$VERSION" "$(awk '{print $1}' SHA256SUMS)" \
     'https://github.com/CJHwong/homebrew-tap/releases/download/remote-come-troll-v#{version}/remote-come-troll-#{version}-macos-universal.dmg'
   ```

4. In a clone of `CJHwong/homebrew-tap`, replace `Casks/remote-come-troll.rb` with that output. Compare it with the old cask: only `version` and `sha256` should change. Commit it as `chore(remote-come-troll): update to X.Y.Z` and push.
5. Run `brew update && brew upgrade --cask remote-come-troll` on a Mac, then start the app and check the version in Settings.

Never replace a published tap release or a pushed tag. If a build is wrong, publish a new patch version.

## Restore the CI release

The Release workflow builds, signs and publishes every platform from a tag push. To use it again:

1. Store these values in the repository's GitHub Actions secrets. Keep the originals in secure storage. Only the signing jobs receive key material.

   | Target | Required secrets |
   | --- | --- |
   | macOS | `CODESIGN_IDENTITY` (full Developer ID Application name), `MACOS_CERTIFICATE_BASE64` (base64 PKCS#12 certificate and private key), `MACOS_CERTIFICATE_PASSWORD` |
   | Android | `ANDROID_KEYSTORE_BASE64`, `ANDROID_STORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD` |

   Apple notarization is optional. Supply all three of `APPLE_API_KEY_BASE64` (the private P8 file), `APPLE_API_KEY_ID` and `APPLE_API_ISSUER` to notarize and staple the app and DMG. Without them the Mac release is signed only. Keep using the original Android release key so existing installs can upgrade.

2. Decide where the DMG lives. The workflow publishes to this repository's releases, and its Homebrew job writes a cask that points there. The cask now points to the tap releases. Either keep that URL in the workflow's cask step or accept the move.
3. Run `gh workflow enable release.yml`.
4. Run **Actions → Release → Run workflow** on the intended branch to rehearse. This runs all project checks and packages native Linux executables for x86-64 and ARM64. A manual run never reads signing keys, creates a tag or publishes a release.

Then publish with a tag:

1. Prepare the version as in [Prepare the version](#1-prepare-the-version). Confirm that both signing identities are ready before tagging.
2. Push an annotated tag named `vX.Y.Z` for that tested commit. Only a tag push can publish. Restrict tag creation to release maintainers.
3. Check the release run. It repeats project checks, signs and verifies the universal macOS DMG and ARM64 APK, and verifies both native Linux archives. The publishing job creates a draft with all four packages and `SHA256SUMS`, then publishes the draft.
4. Download the packages and `SHA256SUMS` to an empty directory and run `shasum -a 256 -c SHA256SUMS`.

A missing signing input or mismatched version stops the release before publication. On failure, inspect the Actions log and any existing draft before rerunning. Never replace an already published tag.

The release job writes `Casks/remote-come-troll.rb` in `CJHwong/homebrew-tap` after a tag publishes. A tag with a hyphen is a prerelease and does not update the cask. `HOMEBREW_TAP_KEY` is a deploy key with write access to the tap repository only. Without the key, the job warns and leaves the cask unchanged.

Users install the released app with:

```sh
brew install --cask CJHwong/tap/remote-come-troll
```
