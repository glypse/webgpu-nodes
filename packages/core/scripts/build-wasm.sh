#!/usr/bin/env bash
# Builds the core's WebAssembly bindings into packages/core/wasm: a release
# build for wasm32 and wasm-bindgen's web glue. wasm-opt isn't run: on top of fat LTO
# it changes neither speed (`scripts/perf.ts`) nor size by more than 2%, and takes a minute.
set -euo pipefail

core="$(cd "$(dirname "$0")/.." && pwd)"
out="$core/wasm"
# Own target dir: cargo locks the whole target dir, so a shared one would
# serialise this build behind the native test and lint runs.
target_dir="${CARGO_TARGET_DIR:-$core/target/wasm}"

cd "$core"
CARGO_TARGET_DIR="$target_dir" cargo build -p core-wasm --target wasm32-unknown-unknown --release

rm -rf "$out"
wasm-bindgen --target web --remove-name-section --remove-producers-section --out-dir "$out" \
	"$target_dir/wasm32-unknown-unknown/release/core_wasm.wasm"

ls -l "$out"/*.wasm
