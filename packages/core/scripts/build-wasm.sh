#!/usr/bin/env bash
# Builds the core's WebAssembly bindings into packages/core/wasm: a release
# build for wasm32, wasm-bindgen's web glue, and wasm-opt when it's installed.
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

if command -v wasm-opt >/dev/null 2>&1; then
	wasm-opt -O3 -o "$out/optimised.wasm" "$out/core_wasm_bg.wasm"
	mv "$out/optimised.wasm" "$out/core_wasm_bg.wasm"
else
	echo "note: wasm-opt isn't installed, so the .wasm isn't size-optimised" >&2
fi

ls -l "$out"/*.wasm
