# Changelog

All notable changes to this project are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Dumbpipe remote access with a v3 ticket QR, a bundled `rc-troll-pipe`, and an
  in-process Android transport.
- Console-first phone navigation: onboarding and error are full screens, and a
  saved ticket opens the console.
- A header connection dot that opens the native scan, copy, and disconnect sheet.
- Persistent daily logs, request panic capture, `rc-troll doctor`, and an Open
  logs folder menu item.
- CI checks for formatting, clippy, cargo-deny, native tests, and the phone app.

### Changed

- Centralized workspace metadata, lints, and the Rust 1.93 toolchain.
- Replaced the unmaintained `chrono` crate with `std` and `time`.
- Added a dedicated `phone` Cargo profile for the Android shared library.

### Removed

- The tailcat transport, its enrollment flow, and the Android `libtailcat.so`.
