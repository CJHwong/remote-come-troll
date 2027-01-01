# Remote Come Troll for Android

The phone app scans a pairing code from the desktop app and opens the web console over an in-process dumbpipe connection. The Android application ID stays `com.hoss.remote_come_troll_phone` across a repository rename. Keep the same signing identity when upgrading a device.

## Build and test

Use the Flutter version pinned in [CI](../../.github/workflows/project-checks.yml), Android SDK and JDK 17. Run these commands in `apps/phone`.

```sh
flutter pub get
flutter analyze
flutter test
flutter build apk --debug --target-platform android-arm64
```

The native library is generated, not checked in. Build it before the APK with `bash tool/build_pipe.sh`. The script needs Rust, cargo-ndk and an Android NDK. Set `ANDROID_NDK_HOME` if cargo-ndk cannot locate it. CI builds it from the same revision before it runs the Flutter build, so the Dart FFI and the library cannot disagree.

Use the debug build in an emulator only. On a real phone, install the [release build](#release-build): Android lets any computer that the phone allows for debugging open a debug build, with its page and its saved files.

## Pair and verify

1. Start the desktop web server, open **Connect**, and turn on remote access. Choose **Pair New Device**. The QR code holds a reachability ticket and a single-use code. The code expires after ten minutes, and the panel shows the time left.
2. Scan the private QR code in the Android app. Keep the code out of logs and screenshots. The phone exchanges the code for a device token and stores it in secure storage.
3. Confirm the phone and web console show the same tmux sessions. Standalone terminal tabs stay in the Mac menu. Background and reopen the app, change networks and verify the saved token reconnects. A disconnected SSH machine should leave local sessions usable.
4. To revoke one device, press **Revoke** on its row in **Connect**. Press **Revoke all devices** to clear the list. A revoked device loses its session immediately and must scan a fresh code to return. **Rotate address** replaces the host identity and ticket. Each phone then needs a new code from **Pair New Device**. After the scan, the app offers to replace the old entry of that computer.

## Notifications

The app asks for two permissions on the first connection: to show notifications, and to run in the background without a battery limit. The second one is optional, but alerts come late without it.

- The app keeps its private connection open while it is behind other apps. It uses no push service, so nothing about a session passes through Google.
- Alerts come from the connected computer and the machines it watches.
- A message from another agent that [waits for you](../../docs/guides.md#release-a-held-message) makes an alert too.
- A notification of a finished turn shows the session name and the start of the reply. Swipe it down to read more. When the phone hides sensitive notifications on its lock screen, only the session name and its state show there.
- A reply from a notification that does not arrive for sure stays in the private files of the app. The next time the console of that computer is open, the app puts the text in the message box of its session and deletes its own copy. **Discard** in the notification deletes it too, and so does **Remove this computer**. With an older version on the computer, the text stays on the phone.
- Alerts stay quiet while the app is in front. The app keeps the screen on for five minutes after the last touch, and then the screen timeout of the phone applies.
- Swipe the app away to stop the connection and the alerts.
- The app writes when each alert came, how old it was, and the battery level to `Android/data/com.hoss.remote_come_troll_phone/files/alerts.log`. The log holds no names and no text.

## Release build

Create a private, untracked `android/key.properties` with `storeFile`, `storePassword`, `keyAlias` and `keyPassword`. Use an absolute path to the release keystore outside the checkout. Preserve the signing key and increment the build number for updates.

A phone that runs a debug build from the same computer accepts a release build with the same key, and it keeps its pairing. That key is `~/.android/debug.keystore`, with the alias `androiddebugkey` and the password `android` for both the store and the key. Every Android SDK uses this password, so keep the file private and use a key of your own for an app that you give to others.

Run `flutter build apk --release --target-platform android-arm64`. Release builds require the signing properties. Debug builds continue using the development key. Check the APK with Android SDK `apksigner verify --print-certs` and compare the certificate with the intended distribution identity before publishing.
