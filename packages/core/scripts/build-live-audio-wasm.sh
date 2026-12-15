#!/usr/bin/env bash
# Builds the live audio worklet's block program (crates/live-audio) for size, with the
# `player` profile and wasm-opt -Oz, into packages/core/live-audio-wasm/live-audio.wasm.
set -euo pipefail

core="$(cd "$(dirname "$0")/.." && pwd)"
out="$core/live-audio-wasm"
target_dir="${CARGO_TARGET_DIR:-$core/target/live-audio}"

if ! command -v wasm-opt >/dev/null 2>&1; then
	echo "wasm-opt is required to size the worklet (binaryen: brew install binaryen, dnf install binaryen)" >&2
	exit 1
fi

cd "$core"
CARGO_TARGET_DIR="$target_dir" cargo build -p live-audio --target wasm32-unknown-unknown --profile player

rm -rf "$out"
mkdir -p "$out"
wasm-opt -Oz --converge \
	--enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
	--strip-debug --strip-producers \
	-o "$out/live-audio.wasm" "$target_dir/wasm32-unknown-unknown/player/live_audio.wasm"

ls -l "$out"
