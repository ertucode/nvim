#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}
platform=$(ls -d "$sdk"/platforms/android-* | sort -V | tail -1)
build_tools=$(ls -d "$sdk"/build-tools/* | sort -V | tail -1)
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT

mkdir -p "$out/classes" "$out/dex" "$root/assets"
javac -source 8 -target 8 -classpath "$platform/android.jar" \
  -d "$out/classes" "$root/android-thumb/Thumb.java"
"$build_tools/d8" --lib "$platform/android.jar" --output "$out/dex" \
  "$out"/classes/com/ertu/Thumb*.class
cp "$out/dex/classes.dex" "$root/assets/android-thumb.dex"
