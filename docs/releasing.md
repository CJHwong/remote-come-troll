# Release Remote Come Troll

## Current state

Releases run from the maintainer's Mac with one command, `scripts/ship.sh`. The Release workflow is disabled.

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
- The maintainer's Mac has only an Apple Development identity. `scripts/release.sh` accepts it, without notarization. Gatekeeper refuses such an app while it carries the download mark. The cask removes the quarantine attribute after install, so installing from the tap is the trust decision.

## Publish a release

Run this on the maintainer's Mac, from a clean checkout:

```sh
bash scripts/ship.sh X.Y.Z
```

The Mac needs an Apple Development identity in the login keychain, both Rust targets (`aarch64-apple-darwin` and `x86_64-apple-darwin`), and `gh` signed in with write access to both repositories. Write the release notes under `[Unreleased]` in `CHANGELOG.md` first, because an empty section stops the release.

| Stage | What it does | How a second run knows it is finished |
| --- | --- | --- |
| Prepare | `scripts/bump-version.sh` sets every version and dates the changelog on `chore/release-X.Y.Z`, then the script opens the pull request. | `main` carries the version, or the pull request is open. |
| Checks | Waits until every check that `main` requires has passed, then merges. | `main` carries the version. |
| Tag | Shows the release commit and asks. Then it pushes the annotated tag `vX.Y.Z`. | The tag is on GitHub. |
| Build | Checks out the tag, runs `scripts/release.sh`, and checks the version, both architectures and the signatures. | The tap release exists. |
| Publish | Uploads the DMG and `SHA256SUMS` to the tap release `remote-come-troll-vX.Y.Z`. | The tap release exists. |
| Cask | Downloads the release again, checks its checksum, and pushes the cask. It stops if more than the version and the checksum change. | The cask is the same. |

If a stage fails, fix the cause and run the same command again. At the end the script returns to the branch you were on.

| Option | Effect |
| --- | --- |
| `--yes` | Does not ask before the tag. |
| `--upgrade` | Also quits the app on this Mac, upgrades it with Homebrew, updates the runtime and opens it again. |
| `--upgrade-host HOST` | Also updates the `rc-troll` runtime on `HOST` over SSH. Repeat it for more hosts. |

Set `CODESIGN_IDENTITY` to sign with another identity. Never replace a published tap release or a pushed tag. If a build is wrong, publish a new patch version.

The question checks with real clients are not part of this command: `tests/question-probe.py`, `tests/message-probe.py` and `tests/remote-message-probe.py`. Run them when a release changes how messages or answers are sent.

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

1. Set the version with `bash scripts/bump-version.sh X.Y.Z` and merge it through a pull request. Confirm that both signing identities are ready before tagging.
2. Push an annotated tag named `vX.Y.Z` for that tested commit. Only a tag push can publish. Restrict tag creation to release maintainers.
3. Check the release run. It repeats project checks, signs and verifies the universal macOS DMG and ARM64 APK, and verifies both native Linux archives. The publishing job creates a draft with all four packages and `SHA256SUMS`, then publishes the draft.
4. Download the packages and `SHA256SUMS` to an empty directory and run `shasum -a 256 -c SHA256SUMS`.

A missing signing input or mismatched version stops the release before publication. On failure, inspect the Actions log and any existing draft before rerunning. Never replace an already published tag.

The release job writes `Casks/remote-come-troll.rb` in `CJHwong/homebrew-tap` after a tag publishes. A tag with a hyphen is a prerelease and does not update the cask. `HOMEBREW_TAP_KEY` is a deploy key with write access to the tap repository only. Without the key, the job warns and leaves the cask unchanged.

Users install the released app with:

```sh
brew install --cask CJHwong/tap/remote-come-troll
```
