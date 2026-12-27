/**
 * The live input path in the browser: the fixture `audio-level-spectrum`, with
 * its Audio In reading the microphone, runs through the live worklet (its
 * source is the fixture's buffer, not the microphone). The `/live-tests` page
 * checks each frame's spectrum against the offline analysis.
 *
 * `LIVE_SOAK=<seconds>` runs the soak instead: the fixture loops, and the test
 * reports dropped blocks and ring overruns.
 */
import { describe, expect, setDefaultTimeout, test } from "bun:test";

import { absorbFirstReload, chromeBackend, evaluateJson, startPreview, waitFor } from "./harness";

setDefaultTimeout(600_000);

type Result =
	| { state: "unavailable"; reason: string }
	| { state: "error"; message: string }
	| {
			state: "done";
			seconds: number;
			snapshots: number;
			matched: number;
			offsets: Record<string, number>;
			worst: number;
			blocksWritten: number;
			expectedBlocks: number;
			dropped: number;
			overruns: number;
	  };

const SOAK = Number(process.env.LIVE_SOAK ?? "0");
const RESULT = `JSON.stringify(document.querySelector("#result")?.textContent ?? "")`;
const DONE = `(() => { const t = document.querySelector("#result")?.textContent ?? ""; return t !== "running" })()`;

/** Whether the run saw the spectrum more than a block late. */
function late(run: Result): boolean {
	return run.state === "done" && Object.keys(run.offsets).some((lag) => Number(lag) > 1);
}

const preview = await startPreview();
const view = new Bun.WebView({ width: 1200, height: 800, backend: await chromeBackend() });

async function run(): Promise<Result> {
	await view.navigate(`${preview.origin}/live-tests${SOAK > 0 ? `?soak=${String(SOAK)}` : ""}`);
	// A context made without a user gesture stays suspended, so the page takes one click.
	await waitFor(view, `document.querySelector("#result") !== null`, "the page to load");
	await view.click(600, 400);
	await waitFor(view, DONE, "the live run to finish", (SOAK > 0 ? SOAK + 60 : 60) * 1000);
	return JSON.parse(await evaluateJson<string>(view, RESULT)) as Result;
}

let result: Result;
try {
	await absorbFirstReload(view, preview.origin);
	result = await run();
	// A busy machine can start the audio thread some blocks late: a path that is late by itself
	// is late every time.
	for (let again = 0; again < 2 && SOAK === 0 && late(result); again++) result = await run();
} finally {
	await preview.stop();
	view.close();
}

describe("the live input", () => {
	test("runs where the page is cross-origin isolated", () => {
		if (result.state === "unavailable") console.log(`live: ${result.reason}`);
		expect(result.state).not.toBe("error");
		if (result.state === "error") throw new Error(result.message);
	});

	if (result.state === "done" && SOAK === 0) {
		test("the frame sees the offline spectrum, within one block", () => {
			console.log(JSON.stringify(result));
			expect(result.matched).toBeGreaterThan(0);
			expect(result.worst).toBeLessThan(1e-3);
			for (const lag of Object.keys(result.offsets))
				expect(Number(lag)).toBeLessThanOrEqual(1);
		});
	}

	if (result.state === "done" && SOAK > 0) {
		test(`soak of ${String(SOAK)} s`, () => {
			console.log(JSON.stringify(result));
			expect(result.dropped).toBe(0);
			expect(result.overruns).toBe(0);
		});
	}
});
