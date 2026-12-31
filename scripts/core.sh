#!/bin/bash
# Builds the Rust core as a static library, and the `vincennes` program, in core/target/universal.
# usage: scripts/core.sh [--universal]
set -euo pipefail
cd "$(dirname "$0")/../core"
export MACOSX_DEPLOYMENT_TARGET=14.0
host=$(rustc -vV | sed -n 's/^host: //p')
targets=("$host")
[ "${1:-}" = --universal ] && targets=(aarch64-apple-darwin x86_64-apple-darwin)
libs=()
programs=()
for target in "${targets[@]}"; do
  rustup target add "$target" >/dev/null 2>&1 || true
  cargo build --release --locked --target "$target" -p vincennes-ffi -p vincennes-cli
  libs+=("target/$target/release/libvincennes_ffi.a")
  programs+=("target/$target/release/vincennes")
done
mkdir -p target/universal
lipo -create "${libs[@]}" -output target/universal/libvincennes_ffi.a
lipo -create "${programs[@]}" -output target/universal/vincennes
lipo -info target/universal/libvincennes_ffi.a target/universal/vincennes
cmp vincennes-ffi/include/vincennes.h ../app/Sources/CVincennes/include/vincennes.h
