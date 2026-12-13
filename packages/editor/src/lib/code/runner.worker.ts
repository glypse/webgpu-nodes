// The script runner's worker: runs group scripts through Comlink, on the core's
// WebAssembly. The page compiles the core once and posts the module here, so the
// worker instantiates it without fetching the bytes again. The core loads on the first
// run, after `init` has set the module. Loaded only when the code pane opens.
import { setCoreWasmModule } from "$core/wasm-module";
import * as Comlink from "comlink";

import type { RunResult } from "./runner";

/** The runner's API, as the page calls it. */
export type RunnerWorkerApi = {
	init(module: WebAssembly.Module): void;
	run(code: string): Promise<RunResult>;
};

Comlink.expose({
	init: (module: WebAssembly.Module): void => {
		setCoreWasmModule(module);
	},
	run: async (code: string): Promise<RunResult> => {
		const { runScript } = await import("./runner");
		return runScript(code);
	},
} satisfies RunnerWorkerApi);
