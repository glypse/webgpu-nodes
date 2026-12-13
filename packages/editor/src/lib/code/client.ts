import type { WorkerShape } from "@valtown/codemirror-ts/worker";
import * as Comlink from "comlink";

import type { CheckerWorker } from "./checker";
import type { Stripped } from "./protocol";
import type { RunResult } from "./runner";

/** The checker in its worker: the shape the CodeMirror extensions take, and `strip`. */
export type CheckerClient = {
	shape: WorkerShape;
	strip(source: string): Promise<Stripped>;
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

/** Starts the script runner's worker. Only the code pane calls this, when it opens. */
export function startRunner(): RunnerClient {
	const worker = new Worker(new URL("./runner.worker", import.meta.url), {
		type: "module",
	});
	const api = Comlink.wrap<{ run(code: string): Promise<RunResult> }>(worker);
	return {
		run: (code) => api.run(code),
		dispose: () => {
			worker.terminate();
		},
	};
}
