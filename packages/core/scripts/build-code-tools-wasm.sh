#!/usr/bin/env bash
# Builds the code pane's Oxc module (crates/code-tools, `wasm` feature) into
# packages/core/code-tools-wasm: a release build for wasm32, wasm-bindgen's web glue,
# and wasm-opt when it's installed.
set -euo pipefail

core="$(cd "$(dirname "$0")/.." && pwd)"
out="$core/code-tools-wasm"
target_dir="${CARGO_TARGET_DIR:-$core/target/code-tools}"

cd "$core"
CARGO_TARGET_DIR="$target_dir" cargo build -p code-tools --target wasm32-unknown-unknown --release --features wasm

rm -rf "$out"
wasm-bindgen --target web --remove-name-section --remove-producers-section --out-dir "$out" \
	"$target_dir/wasm32-unknown-unknown/release/code_tools.wasm"

if command -v wasm-opt >/dev/null 2>&1; then
	wasm-opt -O3 -o "$out/optimised.wasm" "$out/code_tools_bg.wasm"
	mv "$out/optimised.wasm" "$out/code_tools_bg.wasm"
else
	echo "note: wasm-opt isn't installed, so the .wasm isn't size-optimised" >&2
fi

ls -l "$out"/*.wasm
