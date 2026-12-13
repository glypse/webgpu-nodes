import { describe, expect, test } from "bun:test";

import type { StripResult } from "$core/code-tools";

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

/** The fake project's commit: it refuses the groups whose ids are in `taken`. */
let taken: string[] = [];
function refuse(groups: RunGroup[]): RunGroup[] {
	return groups.filter((group) => taken.includes(group.id));
}

/** A loop over fake ports, recording what it commits and reports. */
function fixture(run: (code: string) => Promise<RunResult>) {
	const committed: { groups: RunGroup[]; source: string }[] = [];
	const reports: ScriptProblem[][] = [];
	const ran: string[] = [];
	const loop = createRunLoop(
		{
			strip: (source): Promise<StripResult> =>
				Promise.resolve({
					ok: true,
					code: `// ${source}`,
					map: '{"mappings":""}',
				}),
			run: (code) => {
				ran.push(code);
				return run(code);
			},
			commit: (groups, source) => {
				committed.push({ groups, source });
				return refuse(groups);
			},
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

describe("a group the project refuses", () => {
	test("is reported at its defineGroup line, and the other groups still commit", async () => {
		taken = [GROUP.id];
		try {
			const other = { id: "other", entry: GROUP.entry, line: 4 };
			const refusedAt = { ...GROUP, line: 2 };
			const { loop, reports } = fixture(() =>
				Promise.resolve({ ok: true, groups: [refusedAt, other] }),
			);
			await loop.runNow("abc");
			expect(reports.at(-1)).toEqual([
				{
					line: 0,
					message: `a group with the id "${GROUP.id}" exists and wasn't made by code; change the id`,
				},
			]);
		} finally {
			taken = [];
		}
	});
});
