import { coreWasmModule } from "$core";
import type { FormatResult, LintDiagnostic, StripResult } from "$core/code-tools";
import type { WorkerShape } from "@valtown/codemirror-ts/worker";
import * as Comlink from "comlink";

import type { CheckerWorker } from "./checker";
import type { RunResult } from "./runner";
import type { RunnerWorkerApi } from "./runner.worker";

/** The checker in its worker: the shape the CodeMirror extensions take, and the Oxc tools. */
export type CheckerClient = {
	shape: WorkerShape;
	strip(source: string): Promise<StripResult>;
	lint(source: string): Promise<LintDiagnostic[]>;
	format(source: string): Promise<FormatResult>;
	dispose(): void;
};

/** Starts the checker's worker. Only the code pane calls this, when it opens. */
export function startChecker(): CheckerClient {
	const worker = new Worker(new URL("./checker.worker", import.meta.url), {
		type: "module",
	});
	const remote = Comlink.wrap<CheckerWorker>(worker);
	void remote.initialize();
	return {
		shape: remote,
		strip: (source) => remote.strip(source),
		lint: (source) => remote.lint(source),
		format: (source) => remote.format(source),
		dispose: () => {
			worker.terminate();
		},
	};
}

/** The script runner's worker, reached through Comlink. */
export type RunnerClient = {
	run(code: string): Promise<RunResult>;
	dispose(): void;
};

/**
 * Starts the script runner's worker, and gives it the page's compiled core, so it doesn't
 * fetch the core again. Only the code pane calls this, when it opens.
 */
export function startRunner(): RunnerClient {
	const worker = new Worker(new URL("./runner.worker", import.meta.url), {
		type: "module",
	});
	const api = Comlink.wrap<RunnerWorkerApi>(worker);
	const module = coreWasmModule();
	if (module) void api.init(module);
	return {
		run: (code) => api.run(code),
		dispose: () => {
			worker.terminate();
		},
	};
}
