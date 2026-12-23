// Builds the core's WebAssembly bindings into packages/core/wasm: a release
// build for wasm32 and wasm-bindgen's web glue. wasm-opt isn't run: on top of fat LTO
// it changes neither speed (`scripts/perf.ts`) nor size by more than 2%, and takes a minute.
import { rmSync } from "node:fs";
import { join } from "node:path";

import { cargoTargetDir, listFiles, run, shippedBuildEnv } from "./build-support";

const core = join(import.meta.dir, "..");
const out = join(core, "wasm");
// Own target dir: cargo locks the whole target dir, so a shared one would
// serialise this build behind the native test and lint runs.
const targetDir = cargoTargetDir(join(core, "target/wasm"));

await run(
	["cargo", "build", "-p", "core-wasm", "--target", "wasm32-unknown-unknown", "--release"],
	core,
	shippedBuildEnv(targetDir),
);

rmSync(out, { recursive: true, force: true });
await run(
	[
		"wasm-bindgen",
		"--target",
		"web",
		"--remove-name-section",
		"--remove-producers-section",
		"--out-dir",
		out,
		join(targetDir, "wasm32-unknown-unknown/release/core_wasm.wasm"),
	],
	core,
);

listFiles(out, ".wasm");
