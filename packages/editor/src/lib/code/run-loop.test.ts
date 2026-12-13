import { describe, expect, test } from "bun:test";

import type { Stripped } from "./protocol";
import { createRunLoop, type ScriptProblem } from "./run-loop";
import type { RunGroup, RunResult } from "./runner";

const GROUP: RunGroup = {
	id: "my-group",
	entry: {
		id: "my-group@hash",
		label: "My group",
		aliases: [],
		category: "group",
		section: [],
		dependencies: [],
		definition: {
			nodes: [],
			edges: [],
			locked: false,
			typeVariables: [],
			inputs: [],
			outputs: [],
			defaults: {},
		},
	},
};

/** A loop over fake ports, recording what it commits and reports. */
function fixture(run: (code: string) => Promise<RunResult>) {
	const committed: { groups: RunGroup[]; source: string }[] = [];
	const reports: ScriptProblem[][] = [];
	const ran: string[] = [];
	const loop = createRunLoop(
		{
			strip: (source): Promise<Stripped> =>
				Promise.resolve({
					code: `// ${source}`,
					map: '{"mappings":""}',
				}),
			run: (code) => {
				ran.push(code);
				return run(code);
			},
			commit: (groups, source) => committed.push({ groups, source }),
			report: (problems) => reports.push(problems),
		},
		{ delay: 10 },
	);
	return { loop, committed, reports, ran };
}

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

describe("createRunLoop", () => {
	test("runs once after the last of a burst of edits", async () => {
		const { loop, ran, committed } = fixture(() =>
			Promise.resolve({ ok: true as const, groups: [GROUP] }),
		);
		loop.edit("a");
		loop.edit("ab");
		loop.edit("abc");
		await pause(40);
		expect(ran).toEqual(["// abc"]);
		expect(committed).toEqual([{ groups: [GROUP], source: "abc" }]);
		loop.dispose();
	});

	test("Run now skips the pause and runs the script at once", async () => {
		const { loop, committed } = fixture(() =>
			Promise.resolve({ ok: true as const, groups: [GROUP] }),
		);
		await loop.runNow("now");
		expect(committed).toEqual([{ groups: [GROUP], source: "now" }]);
		loop.dispose();
	});

	test("maps a failure's line back to the source line", async () => {
		const { loop, reports } = fixture(() =>
			Promise.resolve({ ok: false as const, errors: [{ message: "no such op", line: 0 }] }),
		);
		await loop.runNow("x");
		expect(reports.at(-1)).toEqual([{ line: 0, message: "no such op" }]);
		loop.dispose();
	});

	test("a slow run never overwrites the groups of a newer one", async () => {
		const slow: Promise<RunResult> = pause(30).then(() => ({
			ok: true as const,
			groups: [GROUP],
		}));
		const { loop, committed } = fixture((code) =>
			code === "// old" ? slow : Promise.resolve({ ok: true as const, groups: [] }),
		);
		const first = loop.runNow("old");
		await loop.runNow("new");
		await first;
		expect(committed.map((c) => c.source)).toEqual(["new"]);
		loop.dispose();
	});
});
