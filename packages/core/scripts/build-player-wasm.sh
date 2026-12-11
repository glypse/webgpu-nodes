#!/usr/bin/env bash
# Builds the player's frame evaluator (crates/player-core) for size: the `player`
# profile, then wasm-opt -Oz. Writes packages/core/player-wasm/player-core.wasm.
set -euo pipefail

core="$(cd "$(dirname "$0")/.." && pwd)"
out="$core/player-wasm"
target_dir="${CARGO_TARGET_DIR:-$core/target/player}"

if ! command -v wasm-opt >/dev/null 2>&1; then
	echo "wasm-opt is required to size the player (brew install binaryen)" >&2
	exit 1
fi

cd "$core"
CARGO_TARGET_DIR="$target_dir" cargo build -p player-core --target wasm32-unknown-unknown --profile player

rm -rf "$out"
mkdir -p "$out"
# rustc's wasm uses bulk memory and the sign-extension and saturating conversions, which wasm-opt has to be told about.
wasm-opt -Oz --converge \
	--enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
	--strip-debug --strip-producers \
	-o "$out/player-core.wasm" "$target_dir/wasm32-unknown-unknown/player/player_core.wasm"

ls -l "$out/player-core.wasm"
