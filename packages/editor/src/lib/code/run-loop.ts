import type { StripResult } from "$core/code-tools";

import type { RunGroup, RunResult } from "./runner";
import { sourceLines } from "./sourcemap";

/** A problem in the script, at a line (zero-based) of the source. */
export type ScriptProblem = { line: number; message: string };

/** What the loop calls: the checker's stripping, the runner, and the project. */
export type RunLoopPorts = {
	/** The script with its types removed, or the parser's error. */
	strip(source: string): Promise<StripResult>;
	run(code: string): Promise<RunResult>;
	/**
	 * The script defined these groups; import them into the project, with the source they
	 * came from. Returns the groups the project refused.
	 */
	commit(groups: RunGroup[], source: string): RunGroup[];
	/** The problems of the latest run, or none once it succeeds. */
	report(problems: ScriptProblem[]): void;
};

export type RunLoop = {
	/** Runs the script after a pause, so typing doesn't run it on every key. */
	edit(source: string): void;
	/** Runs the script now (Ctrl/Cmd+Enter). */
	runNow(source: string): Promise<void>;
	dispose(): void;
};

/** How long the script waits after an edit before it runs. */
export const RUN_DELAY_MS = 400;

/**
 * The live run: strip the script, run it, and import what it defines. Only the
 * latest run commits, so a slow run can't overwrite a newer one's groups.
 */
export function createRunLoop(
	ports: RunLoopPorts,
	{ delay = RUN_DELAY_MS }: { delay?: number } = {},
): RunLoop {
	let version = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;

	async function run(source: string): Promise<void> {
		const current = ++version;
		const stripped = await ports.strip(source);
		if (current !== version) return;
		if (!stripped.ok) {
			ports.report([
				{
					line: Math.max((stripped.error.line ?? 1) - 1, 0),
					message: stripped.error.message,
				},
			]);
			return;
		}
		const result = await ports.run(stripped.code);
		if (current !== version) return;
		const lines = sourceLines(stripped.map);
		const at = (generated: number | undefined) =>
			generated === undefined ? 0 : (lines[generated] ?? 0);
		if (result.ok) {
			const refused = ports.commit(result.groups, source);
			ports.report(
				refused.map((group) => ({
					line: at(group.line),
					message: `a group with the id "${group.id}" exists and wasn't made by code; change the id`,
				})),
			);
			return;
		}
		ports.report(
			result.errors.map((error) => ({
				line: at(error.line),
				message: error.message,
			})),
		);
	}

	return {
		edit(source) {
			if (timer !== undefined) clearTimeout(timer);
			timer = setTimeout(() => {
				timer = undefined;
				void run(source);
			}, delay);
		},
		async runNow(source) {
			if (timer !== undefined) clearTimeout(timer);
			timer = undefined;
			await run(source);
		},
		dispose() {
			if (timer !== undefined) clearTimeout(timer);
			timer = undefined;
			version++;
		},
	};
}
