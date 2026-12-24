// Builds the player's frame evaluator (crates/player-core) once per tier: the `player` profile, then
// wasm-opt -O2 at the same level as the profile. Writes packages/core/player-wasm/player-core<-tier>.wasm,
// where the base tier is player-core.wasm.
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";

import { cargoTargetDir, fail, listFiles, run, shippedBuildEnv } from "./build-support";

const core = join(import.meta.dir, "..");
const out = join(core, "player-wasm");
const targetDir = cargoTargetDir(join(core, "target/player"));

const wasmOpt =
	Bun.which("wasm-opt") ??
	fail(
		"wasm-opt is required to build the player (binaryen: brew install binaryen, dnf install binaryen)",
	);

// Tier name and the player-core features it builds with. Keep in step with `Tier` in
// crates/shader-graph/src/compatibility.rs and the tiers in check-player-size.ts.
const tiers: readonly (readonly [tier: string, features: string])[] = [
	["base", ""],
	["compute", "compute"],
	["cpu", "cpu"],
	["compute-cpu", "compute,cpu"],
];

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
for (const [tier, features] of tiers) {
	await run(
		[
			"cargo",
			"build",
			"-p",
			"player-core",
			"--target",
			"wasm32-unknown-unknown",
			"--profile",
			"player",
			"--features",
			["module", features].join(","),
		],
		core,
		shippedBuildEnv(targetDir),
	);
	const file = tier === "base" ? "player-core.wasm" : `player-core-${tier}.wasm`;
	// rustc's wasm uses bulk memory and the sign-extension and saturating conversions, which wasm-opt has to be told about.
	await run(
		[
			wasmOpt,
			"-O2",
			"--converge",
			"--enable-bulk-memory",
			"--enable-nontrapping-float-to-int",
			"--enable-sign-ext",
			"--enable-mutable-globals",
			"--strip-debug",
			"--strip-producers",
			"-o",
			join(out, file),
			join(targetDir, "wasm32-unknown-unknown/player/player_core.wasm"),
		],
		core,
	);
}

listFiles(out);
