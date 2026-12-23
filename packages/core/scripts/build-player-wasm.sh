#!/usr/bin/env bash
# Builds the player's frame evaluator (crates/player-core) once per tier: the `player` profile, then
# wasm-opt -O2 at the same level as the profile. Writes packages/core/player-wasm/player-core<-tier>.wasm,
# where the base tier is player-core.wasm.
set -euo pipefail

core="$(cd "$(dirname "$0")/.." && pwd)"
out="$core/player-wasm"
target_dir="${CARGO_TARGET_DIR:-$core/target/player}"

if ! command -v wasm-opt >/dev/null 2>&1; then
	echo "wasm-opt is required to build the player (binaryen: brew install binaryen, dnf install binaryen)" >&2
	exit 1
fi

# Tier name and the player-core features it builds with. Keep in step with `Tier` in
# crates/shader-graph/src/compatibility.rs and the tiers in size-budget.json.
tiers="base: compute:compute cpu:cpu compute-cpu:compute,cpu"

cd "$core"
rm -rf "$out"
mkdir -p "$out"
for entry in $tiers; do
	tier="${entry%%:*}"
	features="${entry#*:}"
	CARGO_TARGET_DIR="$target_dir" cargo build -p player-core --target wasm32-unknown-unknown --profile player --features "module,$features"
	file="player-core.wasm"
	if [ "$tier" != "base" ]; then
		file="player-core-$tier.wasm"
	fi
	# rustc's wasm uses bulk memory and the sign-extension and saturating conversions, which wasm-opt has to be told about.
	wasm-opt -O2 --converge \
		--enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
		--strip-debug --strip-producers \
		-o "$out/$file" "$target_dir/wasm32-unknown-unknown/player/player_core.wasm"
done

ls -l "$out"
