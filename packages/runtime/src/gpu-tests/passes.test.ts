import { describe, expect, test } from "bun:test";

import { type KnownPasses, passCheck, type PassFields, passKey, reusable } from "./passes";

const fields: PassFields = {
	common: "common",
	evaluator: "evaluator",
	name: "fixture",
	assets: "assets",
	project: "{}",
	expect: "{}",
	browser: "160.0.8195.19",
	backend: "webgpu",
	adapter: "gpu",
};
const text = { plan: '{"passes":[]}', frame: '{"steps":[]}' };

describe("passKey", () => {
	test("each part, changed alone, gives another key", async () => {
		const base = await passKey({ ...fields, ...text });
		for (const name of [...Object.keys(fields), "plan", "frame"]) {
			const changed = { ...fields, ...text, [name]: "changed" };
			expect(await passKey(changed)).not.toBe(base);
		}
	});

	test("the order the fields are given in doesn't matter", async () => {
		const reversed = Object.fromEntries(Object.entries({ ...fields, ...text }).reverse());
		expect(await passKey(reversed)).toBe(await passKey({ ...fields, ...text }));
	});
});

describe("passCheck", () => {
	const known = (all: boolean, stored: string[]): KnownPasses => ({
		all,
		browser: "160.0.8195.19",
		common: "common",
		evaluator: "evaluator",
		assets: {},
		known: stored,
	});

	test("a stored pass is known unless everything is drawn", async () => {
		const key = await passKey({ ...fields, ...text });
		expect(await passCheck(reusable(known(false, [])), fields)(text)).toEqual({
			key,
			known: false,
		});
		expect((await passCheck(reusable(known(false, [key])), fields)(text)).known).toBe(true);
		expect((await passCheck(reusable(known(true, [key])), fields)(text)).known).toBe(false);
	});

	test("a changed frame program or plan is another pass", async () => {
		const check = passCheck(new Set(), fields);
		const base = (await check(text)).key;
		expect((await check({ ...text, frame: '{"steps":[1]}' })).key).not.toBe(base);
		expect((await check({ ...text, plan: `${text.plan} ` })).key).not.toBe(base);
	});
});
