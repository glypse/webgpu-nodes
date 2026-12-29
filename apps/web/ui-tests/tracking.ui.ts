/**
 * Body tracking in the editor, on Chrome's fake camera playing a clip of MediaPipe's test picture
 * (`fixtures/assets/images/mediapipe-pointing-up.jpg`, fitted to the left of a 640 by 480
 * picture, so its mirror image is far from it). The clip is an mjpeg file made in a browser at the
 * start of the file, so no camera of the machine is opened. Nothing reaches `odml.pa.googleapis.com`:
 * `tracking-privacy.ui.ts` proves that.
 *
 * The index tip of the right hand is at (TIP) px of that picture: a Body Point reads it, and
 * a colour shows it as red for x and green for y. The Webcam is mirrored or not, so x is 640 less that
 * with the mirror on. The pixels of the preview's centre must give that place within 12 px.
 *
 * With `TRACKING_SHOTS=<folder>` the test saves the screenshots it takes there, for a look.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import {
	evaluateJson,
	openEditor,
	type Preview,
	startPreview,
	waitFor,
	waitForPicture,
} from "./harness";
import {
	CENTRE,
	counts,
	expectedPlace,
	fixturePicture,
	HOOKS,
	letterboxed,
	plainProject,
	shot,
	TIP,
	TOLERANCE_PX,
	tracked,
	upload,
} from "./tracking-page";

setDefaultTimeout(180_000);

const SHOTS = process.env.TRACKING_SHOTS;

/** The clip: the picture fitted to the left of 640 by 480, as a JPEG, repeated. */
const CLIP_FRAMES = 30;

let preview: Preview | undefined;
let editor: Bun.WebView;
/** The browsers the file opened, closed after it. */
const views: Bun.WebView[] = [];
let clipDir: string | undefined;

/** The preview's centre, read as a place, after `done` is true; rejects after the timeout. */
async function untilPlace(mirror: boolean, what: string) {
	const want = expectedPlace(mirror);
	const condition = `(() => {
		const [x, y] = ${CENTRE};
		return Math.abs(x - ${String(want.x)}) <= ${String(TOLERANCE_PX)} &&
			Math.abs(y - ${String(want.y)}) <= ${String(TOLERANCE_PX)};
	})()`;
	try {
		await waitForPicture(editor, condition, what, 60_000);
	} catch (error) {
		const at = await evaluateJson<number[]>(editor, `JSON.stringify(${CENTRE})`);
		throw new Error(`${String(error)}; the centre shows ${JSON.stringify(at)}`, {
			cause: error,
		});
	}
	const [x = 0, y = 0] = await evaluateJson<number[]>(editor, `JSON.stringify(${CENTRE})`);
	return { x, y };
}

/** Puts a project with no tracker in, so the next project starts its tracking from nothing. */
async function reset() {
	await upload(editor, await plainProject());
	await waitFor(
		editor,
		`window.wgn.preview.program?.trackers.length === 0 && window.__open() === 0`,
		"the tracking stopped",
		30_000,
	);
}

/** Sets what the tracking worker runs after: none, a missing model (`MISSING_MODEL`), or a slow one. */
async function setPrefix(prefix: string) {
	await editor.evaluate(`window.__prefix = ${JSON.stringify(prefix)}`);
}

/** Runs first in the worker: the models' addresses answer nothing, which the worker reports. */
const MISSING_MODEL = `const realFetch = self.fetch;
self.fetch = (url, ...rest) => {
	const address = typeof url === "string" ? url : url.url;
	return address.endsWith(".task") ? Promise.resolve(new Response("", { status: 404 })) : realFetch(url, ...rest);
};`;

/** Runs first in the worker: a model arrives after three seconds, so the load is slow. */
const SLOW_MODEL = `const realFetch = self.fetch;
self.fetch = async (url, ...rest) => {
	const address = typeof url === "string" ? url : url.url;
	if (address.endsWith(".task")) await new Promise((resolve) => setTimeout(resolve, 3000));
	return realFetch(url, ...rest);
};`;

beforeAll(async () => {
	// The flags name the clip before any browser starts: a browser started without them would share
	// its profile and hand the window to the next one, which then has no fake camera.
	clipDir = mkdtempSync(join(tmpdir(), "tracking-ui-"));
	const clip = join(clipDir, "pointing-up.mjpeg");
	process.env.WGN_CHROME_FLAGS = `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream --use-file-for-fake-video-capture=${clip}`;
	preview = await startPreview();
	const made = await letterboxed(
		await fixturePicture("mediapipe-pointing-up.jpg"),
		preview.origin,
	);
	const jpeg = Buffer.from(made.left, "base64");
	writeFileSync(clip, Buffer.concat(Array.from({ length: CLIP_FRAMES }, () => jpeg)));

	editor = await openEditor(preview.origin, { renderer: "webgl2" }, "/editor?test-handles");
	views.push(editor);
	await editor.evaluate(`(() => { ${HOOKS} })()`);
});

afterAll(async () => {
	for (const view of views) view.close();
	await preview?.stop();
	if (clipDir) rmSync(clipDir, { recursive: true, force: true });
});

describe("body tracking in the editor's preview", () => {
	test("a Webcam feeds only the tracker, and its index tip shows where the camera sees it, mirrored", async () => {
		await upload(editor, await tracked("on"));
		const place = await untilPlace(true, "the index tip, mirrored");
		expect(Math.abs(place.x - expectedPlace(true).x)).toBeLessThanOrEqual(TOLERANCE_PX);
		expect(Math.abs(place.y - expectedPlace(true).y)).toBeLessThanOrEqual(TOLERANCE_PX);
		const made = await counts(editor);
		expect(made.made).toBe(1);
		expect(made.alive).toBe(1);
		expect(made.open).toBe(1);
		// The Body Tracking's line, under its settings: hands only, so the runtime and the hand model.
		const note = await evaluateJson<string | null>(
			editor,
			`JSON.stringify(document.querySelector('[data-note="tracking-download"]')?.textContent?.trim() ?? null)`,
		);
		expect(note).toBe("Downloads 22 MB, once");
		await shot(editor, SHOTS, "body-tracking-node");
	});

	test("unmirrored, the index tip is where the camera sees it", async () => {
		await upload(editor, await tracked("off"));
		const place = await untilPlace(false, "the index tip, unmirrored");
		expect(Math.abs(place.x - TIP.x)).toBeLessThanOrEqual(TOLERANCE_PX);
		expect(Math.abs(place.y - TIP.y)).toBeLessThanOrEqual(TOLERANCE_PX);
	});

	test("a Webcam also drawn shares the one stream with its tracker", async () => {
		await upload(editor, await tracked("off", { drawn: true }));
		await untilPlace(false, "the index tip, with the Webcam drawn too");
		const made = await counts(editor);
		expect(made.open).toBe(1);
	});

	test("the smoothing reaches the tracker, and changing it keeps the plan and the worker", async () => {
		const before = await counts(editor);
		/** What the running plan smooths its first tracker by, for the last frame drawn. */
		const smoothing = () =>
			evaluateJson<number>(
				editor,
				`JSON.stringify(window.wgn.preview.program.trackerSmoothing(0))`,
			);
		expect(await smoothing()).toBeCloseTo(0.5);
		await editor.evaluate(
			`(() => { window.__tracking = window.wgn.preview.tracking?.instance; window.__program = window.wgn.preview.program; })()`,
		);
		await editor.evaluate(
			`window.wgn.graph.apply({ kind: "setInputValue", args: { nodeId: "bt", input: "smoothing", value: 0.9 } })`,
		);
		await untilPlace(false, "the index tip after the smoothing change");
		await waitForPicture(
			editor,
			`Math.abs(window.wgn.preview.program.trackerSmoothing(0) - 0.9) < 1e-3`,
			"the new smoothing to reach the tracker",
			10_000,
		);
		const same = await evaluateJson<boolean[]>(
			editor,
			`JSON.stringify([window.wgn.preview.tracking?.instance === window.__tracking, window.wgn.preview.program === window.__program])`,
		);
		// The same worker and the same plan: a smoothing is a live value, not a recompile.
		expect(same).toEqual([true, true]);
		expect(await counts(editor)).toEqual(before);
	});

	test("an edit elsewhere in the graph keeps the same worker", async () => {
		const before = await counts(editor);
		await upload(editor, await tracked("off", { drawn: true, blue: 0.5 }));
		await untilPlace(false, "the index tip after the edit");
		expect(await counts(editor)).toEqual(before);
	});

	test("deleting the Body Tracking ends the worker, and the camera when nothing else reads it", async () => {
		expect((await counts(editor)).open).toBe(1);
		await editor.evaluate(
			`window.wgn.graph.apply({ kind: "deleteNodes", args: { nodeIds: ["bt"] } })`,
		);
		await waitFor(
			editor,
			`window.__workersAlive === 0 && window.__open() === 0`,
			"the worker and the camera ended",
			30_000,
		);
		const after = await counts(editor);
		expect(after.alive).toBe(0);
		expect(after.open).toBe(0);
	});

	test("a model that can't be loaded gives the tracking notice", async () => {
		await reset();
		await setPrefix(MISSING_MODEL);
		await upload(editor, await tracked("on"));
		await waitFor(
			editor,
			`document.querySelector('[data-notice="tracking"]') !== null`,
			"the tracking notice",
			60_000,
		);
		const text = await evaluateJson<string | null>(
			editor,
			`JSON.stringify(document.querySelector('[data-notice="tracking"]')?.textContent ?? null)`,
		);
		expect(text).toContain("Body tracking stopped");
		expect(text).toContain("couldn't be loaded");
		await setPrefix("");
	});

	test("a slow load says what it downloads, once it takes over half a second", async () => {
		await reset();
		await setPrefix(SLOW_MODEL);
		await upload(editor, await tracked("on"));
		await waitFor(
			editor,
			`document.querySelector('[data-notice="tracking"]')?.textContent?.includes("Loading body tracking") === true`,
			"the loading notice",
			30_000,
		);
		const text = await evaluateJson<string | null>(
			editor,
			`JSON.stringify(document.querySelector('[data-notice="tracking"]')?.textContent ?? null)`,
		);
		expect(text).toContain("Downloads 22 MB, once.");
		await shot(editor, SHOTS, "loading-notice");
		await untilPlace(true, "the index tip once loaded");
		await setPrefix("");
	});
});
