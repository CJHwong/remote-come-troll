# Release Remote Come Troll

Run **Actions → Release → Run workflow** on the intended branch to rehearse. This runs all project checks and packages native Linux executables for x86-64 and ARM64. A manual run never reads signing keys, creates a tag or publishes a release.

## Configure signing

Store these values in the repository’s GitHub Actions secrets. Keep the originals in secure storage. Only the signing jobs receive key material.

| Target | Required secrets |
| --- | --- |
| macOS | `CODESIGN_IDENTITY` (full Developer ID Application name), `MACOS_CERTIFICATE_BASE64` (base64 PKCS#12 certificate and private key), `MACOS_CERTIFICATE_PASSWORD` |
| Android | `ANDROID_KEYSTORE_BASE64`, `ANDROID_STORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD` |

Apple notarization is optional. Supply all three of `APPLE_API_KEY_BASE64` (the private P8 file), `APPLE_API_KEY_ID` and `APPLE_API_ISSUER` to notarize and staple the app and DMG. Without them the Mac release is signed only. Keep using the original Android release key so existing installs can upgrade.

## Publish

1. Set the workspace version in `Cargo.toml` and the matching version in `apps/phone/pubspec.yaml`. Increment the Android build number, refresh the lockfile and update the changelog.
2. Run `bash scripts/check-release.sh` and review the tests and rehearsal on the exact revision. Confirm that both signing identities are ready before tagging.
3. Push an annotated tag named `vX.Y.Z` for that tested commit. Only a tag push can publish. Restrict tag creation to release maintainers.
4. Check the release run. It repeats project checks, signs and verifies the universal macOS DMG and ARM64 APK, and verifies both native Linux archives. The publishing job creates a draft with all four packages and `SHA256SUMS`, then publishes the draft.
5. Download the packages and `SHA256SUMS` to an empty directory and run `shasum -a 256 -c SHA256SUMS`.

A missing signing input or mismatched version stops the release before publication. On failure, inspect the Actions log and any existing draft before rerunning. Never replace an already published tag.

## Publish the Homebrew cask

The release job writes `Casks/remote-come-troll.rb` in `CJHwong/homebrew-tap` after a tag publishes. A tag with a hyphen is a prerelease and does not update the cask. Store `HOMEBREW_TAP_KEY` as a repository secret. The key is a deploy key with write access to the tap repository only. Without the key, the job warns and leaves the cask unchanged.

Users install the released app with:

```sh
brew install --cask CJHwong/tap/remote-come-troll
```

To update the cask by hand, run `sh scripts/homebrew-cask.sh VERSION SHA256` and commit the output as `Casks/remote-come-troll.rb`. Take the checksum from the `SHA256SUMS` line for `remote-come-troll-VERSION-macos-universal.dmg`.
