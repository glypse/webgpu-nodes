// Builds the live audio worklet's block program (crates/live-audio) for size, with the
// `player` profile and wasm-opt -Oz, into packages/core/live-audio-wasm/live-audio.wasm.
import { mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";

import { cargoTargetDir, fail, listFiles, run, shippedBuildEnv } from "./build-support";

const core = join(import.meta.dir, "..");
const out = join(core, "live-audio-wasm");
const targetDir = cargoTargetDir(join(core, "target/live-audio"));

const wasmOpt =
	Bun.which("wasm-opt") ??
	fail(
		"wasm-opt is required to size the worklet (binaryen: brew install binaryen, dnf install binaryen)",
	);

await run(
	[
		"cargo",
		"build",
		"-p",
		"live-audio",
		"--target",
		"wasm32-unknown-unknown",
		"--profile",
		"player",
	],
	core,
	shippedBuildEnv(targetDir),
);

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
await run(
	[
		wasmOpt,
		"-Oz",
		"--converge",
		"--enable-bulk-memory",
		"--enable-nontrapping-float-to-int",
		"--enable-sign-ext",
		"--enable-mutable-globals",
		"--strip-debug",
		"--strip-producers",
		"-o",
		join(out, "live-audio.wasm"),
		join(targetDir, "wasm32-unknown-unknown/player/live_audio.wasm"),
	],
	core,
);

listFiles(out);
