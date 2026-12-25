// Builds the core's WebAssembly bindings into packages/core/wasm: a release
// build for wasm32 and wasm-bindgen's web glue. Three modules: the core, and the two the editor
// loads when it first lays out a graph (`graph_layout`, ELK) and first exports a component
// (`export_print`, Oxc), so its first download holds neither. wasm-opt isn't run: on top of fat LTO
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
	[
		"cargo",
		"build",
		"-p",
		"core-wasm",
		"-p",
		"graph-layout",
		"-p",
		"export-print",
		"--target",
		"wasm32-unknown-unknown",
		"--release",
	],
	core,
	shippedBuildEnv(targetDir),
);

rmSync(out, { recursive: true, force: true });
for (const module of ["core_wasm", "graph_layout", "export_print"]) {
	await run(
		[
			"wasm-bindgen",
			"--target",
			"web",
			"--remove-name-section",
			"--remove-producers-section",
			"--out-dir",
			out,
			join(targetDir, `wasm32-unknown-unknown/release/${module}.wasm`),
		],
		core,
	);
}

listFiles(out, ".wasm");
