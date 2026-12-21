/**
 * The `/gpu-tests` page, run by the UI tests: every GPU fixture and node table on one backend. One
 * test per row of the page; a row the page skipped, or whose backend is unavailable here, is a
 * skipped test.
 *
 * `GPU_TESTS_ONLY` is the page's `?only=` filter, a part of the row's name.
 */
import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { absorbFirstReload, chromeBackend, evaluateJson, startPreview, waitFor } from "./harness";

setDefaultTimeout(60_000);

type Backend = "webgpu" | "webgl2";
type Row = { name: string; state: string };

const ROWS = `JSON.stringify([...document.querySelectorAll("main tbody tr")].map((tr) => {
	const [name, , state] = [...tr.cells].map((cell) => cell.textContent.trim());
	return { name, state };
}))`;
const HEADING = `document.querySelector("main h1")?.textContent ?? ""`;

/** Opens the page, waits for every row to finish, and reads the rows and the heading. */
async function runPage(backend: Backend): Promise<{ rows: Row[]; heading: string }> {
	const preview = await startPreview();
	const view = new Bun.WebView({ width: 1400, height: 900, backend: await chromeBackend() });
	try {
		await absorbFirstReload(view, preview.origin);
		const only = process.env.GPU_TESTS_ONLY ?? "";
		await view.navigate(
			`${preview.origin}/gpu-tests?backend=${backend}&only=${encodeURIComponent(only)}`,
		);
		await waitFor(
			view,
			`/^\\s*GPU tests:/.test(${HEADING}) && !(${HEADING}).includes("running")`,
			"the GPU tests to finish",
			600_000,
		);
		const heading = await evaluateJson<string>(view, `JSON.stringify(${HEADING})`);
		return { rows: await evaluateJson<Row[]>(view, ROWS), heading };
	} finally {
		await preview.stop();
		view.close();
	}
}

/** Runs the page on `backend` and declares its tests. */
export async function gpuFixtureTests(backend: Backend): Promise<void> {
	const { rows, heading } = await runPage(backend);
	afterAll(() => {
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
				expect(state).toBe("passed");
			});
		}
	});
}
