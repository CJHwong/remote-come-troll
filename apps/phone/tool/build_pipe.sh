#!/bin/sh
# Build the in-process iroh pipe library and place it in the app.
#
# Requirements: Rust, the aarch64-linux-android target, cargo-ndk, and the
# Android NDK (set ANDROID_NDK_HOME if the toolchain cannot find it).
set -eu

PHONE=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
ROOT=$(CDPATH='' cd -- "$PHONE/../.." && pwd)
cd "$ROOT"

rustup target add aarch64-linux-android
# The workspace release profile strips and links the shared library, which
# makes Android refuse to load it. Keep symbols for the phone artifact.
CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_LTO=false \
    cargo ndk -t arm64-v8a build --release --lib -p rc-troll-pipe

mkdir -p "$PHONE/android/app/src/main/jniLibs/arm64-v8a"
cp "$ROOT/target/aarch64-linux-android/release/librc_troll_pipe.so" \
   "$PHONE/android/app/src/main/jniLibs/arm64-v8a/"
echo "Wrote android/app/src/main/jniLibs/arm64-v8a/librc_troll_pipe.so"
