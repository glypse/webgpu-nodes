/**
 * Audio drives a frame in the browser: the `/gpu-tests` page draws the audio
 * fixture (`fixtures/gpu/audio-level-spectrum`) at its seeked times, with the
 * block analysis the browser makes of its WAV, and checks the pixels that a
 * Level's RMS (held by Block to Frame) and a Spectrum's bin (read from an Array to
 * Texture) give. Each row of the page is a backend the browser has.
 */
import { describe, expect, setDefaultTimeout, test } from "bun:test";

import { absorbFirstReload, chromeBackend, evaluateJson, startPreview, waitFor } from "./harness";

setDefaultTimeout(120_000);

const FIXTURE = "audio-level-spectrum";

type Row = { name: string; backend: string; state: string };

const ROWS = `JSON.stringify([...document.querySelectorAll("main tbody tr")].map((tr) => {
	const [name, backend, state] = [...tr.cells].map((cell) => cell.textContent.trim());
	return { name, backend, state };
}))`;
const HEADING = `document.querySelector("main h1")?.textContent ?? ""`;

const preview = await startPreview();
const view = new Bun.WebView({ width: 1400, height: 900, backend: await chromeBackend() });
let rows: Row[];
try {
	await absorbFirstReload(view, preview.origin);
	await view.navigate(`${preview.origin}/gpu-tests?only=${FIXTURE}`);
	await waitFor(
		view,
		`/^\\s*GPU tests:/.test(${HEADING}) && !(${HEADING}).includes("running")`,
		"the GPU tests to finish",
		300_000,
	);
	rows = await evaluateJson<Row[]>(view, ROWS);
} finally {
	await preview.stop();
	view.close();
}

describe("audio drives the frame", () => {
	test("the page lists the audio fixture", () => {
		expect(rows.some((row) => row.name.includes(FIXTURE))).toBe(true);
	});

	for (const row of rows.filter((r) => r.name.includes(FIXTURE))) {
		test(`${row.name} on ${row.backend}`, () => {
			if (row.state.startsWith("unavailable") || row.state.startsWith("skipped")) {
				console.log(`${row.backend}: ${row.state}`);
				return;
			}
			expect(row.state).toBe("passed");
		});
	}
});
