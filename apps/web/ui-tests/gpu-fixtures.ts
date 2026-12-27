/**
 * The `/gpu-tests` page, run by the UI tests: every GPU fixture and node table on one backend. One
 * test per row of the page; a row the page skipped, or whose backend is unavailable here, is a
 * skipped test. A row whose every fixture has a stored pass is "reused" and passes.
 *
 * `GPU_TESTS_ONLY` is the page's `?only=` filter: parts of the rows' names, comma separated. `GPU_TESTS_ALL=1`
 * draws every fixture again; passes are still stored. What a timed fixture took is printed.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import type { KnownPasses, PassKeys } from "$runtime/gpu-tests";

import { knownPasses, openStore, record, touch } from "./gpu-passes";
import { absorbFirstReload, chromeBackend, evaluateJson, startPreview, waitFor } from "./harness";

setDefaultTimeout(60_000);

type Backend = "webgpu" | "webgl2";
type Row = { name: string; state: string };
type Run = {
	/** What the timed fixtures took, a line each. */
	timings: string[];
	rows: Row[];
	heading: string;
	keys: PassKeys;
};

const ROWS = `JSON.stringify([...document.querySelectorAll("main tbody tr")].map((tr) => {
	const [name, , state] = [...tr.cells].map((cell) => cell.textContent.trim());
	return { name, state };
}))`;
const HEADING = `document.querySelector("main h1")?.textContent ?? ""`;
const TIMINGS = `JSON.stringify([...document.querySelectorAll("main tbody tr")]
	.map((tr) => [...tr.cells].map((cell) => cell.textContent.trim()).join(" "))
	.filter((row) => row.includes(" ms a frame")))`;
const KEYS = `JSON.stringify(window.gpuTestsOutput ?? { reused: [], passed: [] })`;

/**
 * Opens the page, waits for every row to finish, and reads the rows, the heading and the keys
 * of the passes it reused or drew. The page is given what this process knows, and the keys of
 * the stored passes, before its rows run; what passed is stored once the rows have finished.
 */
async function runPage(backend: Backend, known: KnownPasses): Promise<Run> {
	const preview = await startPreview();
	const view = new Bun.WebView({ width: 1400, height: 900, backend: await chromeBackend() });
	try {
		await absorbFirstReload(view, preview.origin);
		const only = process.env.GPU_TESTS_ONLY ?? "";
		await view.navigate(
			`${preview.origin}/gpu-tests?backend=${backend}&only=${encodeURIComponent(only)}&host=1`,
		);
		await view.evaluate(`window.gpuTestsInput = ${JSON.stringify(known)}`);
		await waitFor(
			view,
			`/^\\s*GPU tests:/.test(${HEADING}) && !(${HEADING}).includes("running")`,
			"the GPU tests to finish",
			600_000,
		);
		const heading = await evaluateJson<string>(view, `JSON.stringify(${HEADING})`);
		return {
			rows: await evaluateJson<Row[]>(view, ROWS),
			heading,
			timings: await evaluateJson<string[]>(view, TIMINGS),
			keys: await evaluateJson<PassKeys>(view, KEYS),
		};
	} finally {
		await preview.stop();
		view.close();
	}
}

/** Runs the page on `backend`, stores what passed, and declares its tests. */
export async function gpuFixtureTests(backend: Backend): Promise<void> {
	const store = await openStore(process.env.GPU_TESTS_ALL === "1");
	const { rows, heading, keys, timings } = await runPage(backend, await knownPasses(store));
	await touch(store, keys.reused);
	await record(store, keys.passed);
	afterAll(() => {
		for (const timing of timings) console.log(timing);
		console.log(heading.replace(/\s+/g, " ").trim());
	});

	test("the page lists fixtures", () => {
		expect(rows.length).toBeGreaterThan(0);
	});

	describe(backend, () => {
		for (const { name, state } of rows) {
			if (state.startsWith("skipped") || state.startsWith("unavailable")) {
				test.skip(`${name} (${state})`, () => undefined);
				continue;
			}
			test(name, () => {
				expect(["passed", "reused"]).toContain(state);
			});
		}
	});
}
