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
# The phone profile keeps symbols and skips LTO. The release profile strips
# this shared library, which makes Android refuse to load it.
cargo ndk -t arm64-v8a build --locked --profile phone --lib -p rc-troll-pipe

mkdir -p "$PHONE/android/app/src/main/jniLibs/arm64-v8a"
cp "$ROOT/target/aarch64-linux-android/phone/librc_troll_pipe.so" \
   "$PHONE/android/app/src/main/jniLibs/arm64-v8a/"
echo "Wrote android/app/src/main/jniLibs/arm64-v8a/librc_troll_pipe.so"
