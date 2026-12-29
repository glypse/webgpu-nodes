/**
 * Body tracking in a recording: the points a tracker finds are kept with the recording, and playing
 * it back (in the preview, with no worker and no camera open) answers as the live tracker did.
 *
 * The clip of Chrome's fake camera shows MediaPipe's test picture at the left for half a second,
 * then at the right, so the index tip moves. The Body Point reads the index tip of the right hand.
 *
 * Real-time checks read the preview's centre pixel as a place. The exact checks step the clock as
 * `recording.ui.ts` does (`recording-clock.ts`): a recording of about 90 frames keeps each frame's
 * centre pixel, and its playback, stepped the same way, must draw every one of them within one step
 * of 255. The video export of a recording is compared with the preview's frames at the same times,
 * with and without a simulation zone. A Body Points buffer (WebGPU) is read from the capture.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import type { GraphProject } from "$core";

import {
	clickText,
	evaluateJson,
	openEditor,
	type Preview,
	startPreview,
	waitFor,
	waitForPicture,
} from "./harness";
import { RECORD } from "./recording-clock";
import {
	CENTRE,
	counts,
	expectedPlace,
	fixturePicture,
	type GraphNode,
	HEIGHT,
	HOOKS,
	letterboxed,
	type Link,
	node,
	project,
	shot,
	TOLERANCE_PX,
	tracked,
	upload,
	WIDTH,
} from "./tracking-page";

setDefaultTimeout(240_000);

const SHOTS = process.env.TRACKING_SHOTS;
/** The clip: the left picture for 15 frames, then the right one for 15: half a second each at 30 fps. */
const HALF_CLIP_FRAMES = 15;
/** Seconds of the real-time recording, and of the playback sampled. */
const SECONDS = 2;
/** Frames of the stepped recording, and the wait between two of them for the worker's results. */
const STEPS = 90;
const STEP_WAIT_MS = 40;
/** The preview's canvas, as the stepped clock finds it. */
const PREVIEW = '[aria-label="Preview"] canvas';
/** How far a colour's channel may be from the recorded one: one step of 255. */
const STEP = 1;

type Frame = number[];

let preview: Preview | undefined;
/** The editor the tests drive: the WebGL 2 one, and then the WebGPU one for the buffer. */
let editor: Bun.WebView;
const views: Bun.WebView[] = [];
let clipDir: string | undefined;
/** The picture's right offset, for the place of the right picture's tip. */
let rightOffset = 0;

/** Runs `code` as statements in the page, and reads back the JSON it returns. */
const json = <T>(code: string) => evaluateJson<T>(editor, `(async () => { ${code} })()`);
const centre = () => evaluateJson<number[]>(editor, `JSON.stringify(${CENTRE})`);

/** Which of the clip's pictures a place is, or `other`. */
function whereIs(x: number, y: number): "left" | "right" | "other" {
	const near = (place: { x: number; y: number }) =>
		Math.abs(x - place.x) <= TOLERANCE_PX && Math.abs(y - place.y) <= TOLERANCE_PX;
	if (near(expectedPlace(false))) return "left";
	if (near(expectedPlace(false, rightOffset))) return "right";
	return "other";
}

/** Waits until the preview's centre is one of the clip's two tips, live. */
async function untilTip(what: string) {
	await waitForPicture(
		editor,
		`(() => {
			const [x, y] = ${CENTRE};
			const near = (p) => Math.abs(x - p.x) <= ${String(TOLERANCE_PX)} && Math.abs(y - p.y) <= ${String(TOLERANCE_PX)};
			return near(${JSON.stringify(expectedPlace(false))}) || near(${JSON.stringify(expectedPlace(false, rightOffset))});
		})()`,
		what,
		60_000,
	);
}

/**
 * Samples the preview's centre while the playback runs: one place each `step` seconds of project
 * time, from 0 until `SECONDS - step`.
 */
async function sampleReplay(step: number) {
	const samples: { time: number; where: "left" | "right" | "other"; x: number; y: number }[] = [];
	for (let t = 0; t < SECONDS - step; t += step) {
		await waitForPicture(
			editor,
			`window.wgn.preview.time >= ${String(t)}`,
			`the playback to reach ${String(t)} s`,
			60_000,
		);
		const time = await evaluateJson<number>(editor, `JSON.stringify(window.wgn.preview.time)`);
		const [x = 0, y = 0] = await centre();
		samples.push({ time, where: whereIs(x, y), x, y });
	}
	return samples;
}

/** Expects the samples of a playback to show both tips of the clip, and mostly the clip's tips. */
function expectTheClip(samples: { where: string }[], what: string) {
	const left = samples.filter((s) => s.where === "left").length;
	const right = samples.filter((s) => s.where === "right").length;
	const other = samples.length - left - right;
	expect(left, `${what}: samples at the left tip`).toBeGreaterThan(0);
	expect(right, `${what}: samples at the right tip`).toBeGreaterThan(0);
	expect(
		other,
		`${what}: samples at neither tip: ${JSON.stringify(samples)}`,
	).toBeLessThanOrEqual(samples.length / 4);
}

/**
 * Records `SECONDS` of the live tracking in real time, and returns the recording's id. `ready`
 * waits for the tracker's first result: a recording starts with no points until one arrives.
 */
async function record(
	ready: () => Promise<void> = () => untilTip("the index tip, live, before recording"),
): Promise<string> {
	await ready();
	await editor.evaluate(
		`(() => { window.wgn.preview.startRecording(); window.wgn.preview.play(); })()`,
	);
	await waitForPicture(
		editor,
		`window.wgn.preview.time >= ${String(SECONDS)}`,
		"the recording to reach its end",
		60_000,
	);
	const id = await json<string | null>(
		`const asset = await window.wgn.preview.stopRecording((bytes) => window.wgn.graph.addRecording(bytes)); return JSON.stringify(asset?.id ?? null);`,
	);
	if (!id) throw new Error("nothing was recorded");
	return id;
}

/**
 * Records `STEPS` frames with the clock stepped by the test, as `recording.ui.ts` does, with a
 * short wait between frames for the worker's results. Returns the recording's id and the frames
 * it holds (each frame's time and centre pixel).
 */
async function steppedRecord(): Promise<{ id: string; seen: Frame[] }> {
	await json<null>(
		`await window.__enter(); window.__watchDraws(); await window.__settled(); window.__drawn.length = 0; window.__frames.length = 0; window.wgn.preview.startRecording(); await window.__noted();
		for (let i = 0; i < ${String(STEPS)}; i++) { await window.__frame(); await new Promise((resolve) => setTimeout(resolve, ${String(STEP_WAIT_MS)})); }
		return JSON.stringify(null);`,
	);
	const id = await json<string | null>(
		`const asset = await window.wgn.preview.stopRecording((bytes) => window.wgn.graph.addRecording(bytes)); window.__leave(); return JSON.stringify(asset?.id ?? null);`,
	);
	if (!id) throw new Error("nothing was recorded");
	const duration = await json<number>(
		`return JSON.stringify(window.wgn.graph.assets.find((a) => a.id === ${JSON.stringify(id)}).duration)`,
	);
	const all = await json<Frame[]>(`return JSON.stringify(window.__frames)`);
	return { id, seen: all.filter((f) => (f[0] ?? 0) <= duration + 1e-9) };
}

/** Plays recording `id` stepped by the test until it is `seconds` past, and returns what was drawn. */
async function steppedReplay(id: string, seconds: number): Promise<Frame[]> {
	await json<null>(
		`await window.__enter(); window.__watchDraws(); await window.__settled(); window.__drawn.length = 0; window.__frames.length = 0; await window.wgn.preview.playRecording(${JSON.stringify(id)}); await window.__noted(); await window.__runUntil(${String(seconds)}); window.wgn.preview.pause(); window.__leave(); return JSON.stringify(null);`,
	);
	return json<Frame[]>(`return JSON.stringify(window.__frames)`);
}

/** The pairs of frames of `recorded` and `played` at the same time. */
function pairsAt(recorded: Frame[], played: Frame[]): [Frame, Frame][] {
	const byTime = new Map(played.map((f) => [(f[0] ?? 0).toFixed(6), f]));
	return recorded.flatMap((f): [Frame, Frame][] => {
		const other = byTime.get((f[0] ?? 0).toFixed(6));
		return other ? [[f, other]] : [];
	});
}

/** The centre pixel's three channels of a frame. */
const rgb = (f: Frame) => [f[1] ?? 0, f[2] ?? 0, f[3] ?? 0];

/** The largest channel difference between a frame's centre pixel and a decoded one. */
const worstDiff = (f: Frame, pixel: number[]) =>
	Math.max(...rgb(f).map((v, i) => Math.abs((pixel[i] ?? 0) - v)));

/**
 * The video export of recording `id` from 0 for `seconds` at 30 frames a second, decoded in the
 * page: the centre pixel of each frame, as the browser plays it.
 */
async function exportedCentres(id: string, seconds: number): Promise<number[][]> {
	const fps = 30;
	await json<string>(
		`const blob = await window.wgn.encodeVideo(window.wgn.preview, { format: "webm", quality: "high", recording: ${JSON.stringify(id)}, start: 0, duration: ${String(seconds)}, fps: ${String(fps)} });
		window.__video = URL.createObjectURL(blob);
		return JSON.stringify(window.__video);`,
	);
	return json<number[][]>(
		`const video = document.createElement("video");
		video.muted = true;
		video.src = window.__video;
		await new Promise((resolve, reject) => { video.onloadeddata = resolve; video.onerror = () => reject(new Error("the video can't be played")); });
		const canvas = document.createElement("canvas");
		canvas.width = video.videoWidth; canvas.height = video.videoHeight;
		const context = canvas.getContext("2d", { willReadFrequently: true });
		const out = [];
		for (let k = 0; k < ${String(Math.round(seconds * fps))}; k++) {
			video.currentTime = (k + 0.5) / ${String(fps)};
			await new Promise((resolve) => { video.onseeked = resolve; });
			context.drawImage(video, 0, 0);
			out.push([...context.getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data].slice(0, 3));
		}
		return JSON.stringify(out);`,
	);
}

/** The worst difference between each exported frame and the preview's frame at its time. */
function worstExport(exported: number[][], seen: Frame[]): number {
	let worst = 0;
	for (const [k, pixel] of exported.entries()) {
		const before = seen.findLast((f) => (f[0] ?? 0) <= k / 30 + 1e-6);
		if (before) worst = Math.max(worst, worstDiff(before, pixel));
	}
	return worst;
}

const setQuality = (quality: string) =>
	editor.evaluate(
		`window.wgn.graph.apply({ kind: "setSetting", args: { nodeId: "bt", key: "quality", value: ${JSON.stringify(quality)} } })`,
	);

const setPoint = (point: string) =>
	editor.evaluate(
		`window.wgn.graph.apply({ kind: "setSetting", args: { nodeId: "pt", key: "point", value: ${JSON.stringify(point)} } })`,
	);

/**
 * The tracked graph with a simulation zone: the index tip's x is added up over the frames (a
 * simulation step of its own), red is that sum, green the tip's y, blue its depth. The zone is
 * `recording.ui.ts`'s smallest one.
 */
function trackedSimulation(): Promise<GraphProject> {
	const nodes: GraphNode[] = [
		node("out", "frag-output"),
		node("cam", "webcam", { settings: { mirror: "off" } }),
		node("bt", "body_tracking", {
			settings: { hands: "on", body: "off", face: "off", quality: "lite" },
			values: { smoothing: 0 },
		}),
		node("pt", "body_point", { settings: { point: "righthand_indextip" } }),
		node("split", "separate-vector"),
		node("state", "simulation-input", { values: { acc: 0 }, pairedOutput: "stateEnd" }),
		node("stateEnd", "simulation-output", {
			values: { skip: false },
			items: [{ id: "acc", label: "Acc", type: "f32" }],
		}),
		node("step", "mul"),
		node("next", "add"),
		node("color", "declare", {
			values: { w: 1, x: 0, y: 0, z: 0 },
			types: { declare: "vec4f" },
		}),
	];
	const links: Link[] = [
		["cam", "texture", "bt", "texture"],
		["bt", "tracking", "pt", "tracking"],
		["pt", "position", "split", "v"],
		["split", "x", "step", "operands"],
		["state", "delta-time", "step", "operands"],
		["state", "acc", "next", "operands"],
		["step", "result", "next", "operands"],
		["next", "result", "stateEnd", "acc"],
		["stateEnd", "acc", "color", "x"],
		["split", "y", "color", "y"],
		["pt", "depth", "color", "z"],
		["color", "value", "out", "color"],
	];
	return project(nodes, links);
}

/**
 * Makes the node graph's area the Assets one (the second editor type menu; the preview's comes
 * first), as `recording-controls.ui.ts` does.
 */
async function showAssets() {
	const at = await evaluateJson<{ x: number; y: number }>(
		editor,
		`JSON.stringify((() => { const r = document.querySelectorAll('[title="Editor type"]')[1].getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })())`,
	);
	await editor.click(at.x, at.y);
	await clickText(editor, '[role="menuitem"]', "Assets");
	await waitFor(
		editor,
		`[...document.querySelectorAll("button")].some((b) => b.textContent?.trim() === "Import")`,
		"the Assets area",
	);
}

beforeAll(async () => {
	clipDir = mkdtempSync(join(tmpdir(), "tracking-recording-ui-"));
	const clip = join(clipDir, "pointing-up.mjpeg");
	process.env.WGN_CHROME_FLAGS = `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream --use-file-for-fake-video-capture=${clip}`;
	preview = await startPreview();
	const made = await letterboxed(
		await fixturePicture("mediapipe-pointing-up.jpg"),
		preview.origin,
	);
	rightOffset = made.rightOffset;
	const left = Buffer.from(made.left, "base64");
	const right = Buffer.from(made.right, "base64");
	writeFileSync(
		clip,
		Buffer.concat([
			...Array.from({ length: HALF_CLIP_FRAMES }, () => left),
			...Array.from({ length: HALF_CLIP_FRAMES }, () => right),
		]),
	);
	editor = await openEditor(preview.origin, { renderer: "webgl2" }, "/editor?test-handles");
	views.push(editor);
	await editor.evaluate(`(() => { ${HOOKS} })()`);
	await editor.evaluate(`(() => { ${RECORD} })()`);
	await editor.evaluate(
		`window.__isTarget = (canvas) => canvas.matches(${JSON.stringify(PREVIEW)})`,
	);
});

afterAll(async () => {
	for (const view of views) view.close();
	await preview?.stop();
	if (clipDir) rmSync(clipDir, { recursive: true, force: true });
});

describe("body tracking in a recording", () => {
	test("the points are recorded with the recording, and it plays back with no worker and no camera", async () => {
		// Smoothing 0: the points follow the picture at once, so each half second has its own tip.
		await upload(editor, await tracked("off", { smoothing: 0 }));
		const id = await record();
		const holds = await json<{ tracking: boolean }>(
			`return JSON.stringify(await window.wgn.preview.recordingHolds(${JSON.stringify(id)}))`,
		);
		expect(holds.tracking).toBe(true);
		// The Assets panel's line for the recording says so: the graph's area becomes the Assets one.
		await showAssets();
		await waitFor(
			editor,
			`[...document.querySelectorAll("*")].some((e) => e.childElementCount === 0 && (e.textContent ?? "").includes("Body tracking"))`,
			"the Assets line says Body tracking",
			30_000,
		);
		await shot(editor, SHOTS, "recording-with-tracks");

		const before = await counts(editor);
		await editor.evaluate(`window.wgn.preview.playRecording(${JSON.stringify(id)})`);
		await waitFor(
			editor,
			`window.__workersAlive === 0 && window.__open() === 0`,
			"the worker and the camera stopped for the playback",
			30_000,
		);
		const samples = await sampleReplay(0.1);
		expectTheClip(samples, "the playback");
		const after = await counts(editor);
		expect(after.made).toBe(before.made);
		expect(after.alive).toBe(0);
		expect(after.open).toBe(0);
		await editor.evaluate(`window.wgn.preview.playRecording(undefined)`);
	});

	test("the camera note is for a Webcam that is drawn, not for a tracker alone", async () => {
		// The export's note about gone webcam pictures asks readsCamera: a tracker's camera is not one.
		await upload(editor, await tracked("off", { smoothing: 0 }));
		await untilTip("the tracker running");
		expect(
			await json<boolean>(`return JSON.stringify(window.wgn.preview.readsCamera())`),
			"tracker alone",
		).toBe(false);
		// The Webcam is drawn into the output too: a Webcam nothing reaches is not in the plan.
		await upload(
			editor,
			await project(
				[
					node("out", "frag-output"),
					node("cam", "webcam", { settings: { mirror: "off" } }),
					node("read", "sample-texture", {
						values: { extension: 0, interpolation: 1, level: 0 },
					}),
				],
				[
					["cam", "texture", "read", "texture"],
					["read", "color", "out", "color"],
				],
			),
		);
		expect(
			await json<boolean>(`return JSON.stringify(window.wgn.preview.readsCamera())`),
			"Webcam drawn",
		).toBe(true);
	});

	test("the Body Point switched to the thumb's tip still answers from the recording", async () => {
		await upload(editor, await tracked("off", { smoothing: 0 }));
		const id = await record();
		await setPoint("righthand_thumbtip");
		await editor.evaluate(`window.wgn.preview.playRecording(${JSON.stringify(id)})`);
		const samples = await sampleReplay(0.1);
		// The thumb is elsewhere in the picture: the centre is not the default, which is the corner.
		const moved = samples.filter((s) => s.x > TOLERANCE_PX || s.y > TOLERANCE_PX);
		expect(moved.length, "samples away from the default").toBeGreaterThan(samples.length / 2);
		await editor.evaluate(`window.wgn.preview.playRecording(undefined)`);
		await setPoint("righthand_indextip");
	});

	test("a Quality changed after the recording still answers from it", async () => {
		await upload(editor, await tracked("off", { smoothing: 0 }));
		const id = await record();
		// The tracker's id changes with its Quality: the recorded one is found by its place instead.
		await setQuality("full");
		await editor.evaluate(`window.wgn.preview.playRecording(${JSON.stringify(id)})`);
		const samples = await sampleReplay(0.1);
		expectTheClip(samples, "the playback after the Quality changed");
		await editor.evaluate(`window.wgn.preview.playRecording(undefined)`);
	});

	test("stepped, a playback draws each frame of the recording within a step, the points included", async () => {
		await upload(editor, await tracked("off", { smoothing: 0 }));
		await untilTip("the index tip, live, before the stepped recording");
		const { id, seen } = await steppedRecord();
		expect(seen.length, "frames recorded").toBeGreaterThan(STEPS / 2);
		// The centre moves: the tip is seen in more than one place.
		expect(new Set(seen.map((f) => f[1])).size, "distinct red values recorded").toBeGreaterThan(
			2,
		);
		const played = await steppedReplay(id, seen.at(-1)?.[0] ?? 0);
		const pairs = pairsAt(seen, played);
		expect(pairs.length, "frames played that were recorded").toBe(seen.length);
		for (const [a, b] of pairs) {
			const diff = Math.max(...rgb(a).map((v, i) => Math.abs(v - (rgb(b)[i] ?? 0))));
			expect(
				diff,
				`the frame at ${String(a[0])}: ${JSON.stringify(rgb(a))} vs ${JSON.stringify(rgb(b))}`,
			).toBeLessThanOrEqual(STEP);
		}
	});

	test("the video export of the recording has the preview's frames at the same times", async () => {
		await upload(editor, await tracked("off", { smoothing: 0 }));
		await untilTip("the index tip, live, before the export recording");
		const { id, seen } = await steppedRecord();
		const exported = await exportedCentres(id, 1.5);
		expect(exported.length).toBe(45);
		// Encoded video: a few steps of loss, not the tip moving.
		expect(
			worstExport(exported, seen),
			"the exported frames against the preview's",
		).toBeLessThan(12);
	});

	test("with a simulation zone too, the export has the preview's frames at the same times", async () => {
		await upload(editor, await trackedSimulation());
		await untilTip("the index tip, live, with the simulation");
		const { id, seen } = await steppedRecord();
		const exported = await exportedCentres(id, 1.5);
		expect(
			worstExport(exported, seen),
			"the exported frames against the preview's",
		).toBeLessThan(12);
		// The simulation's red grows over the frames: the export has to integrate it from 0 too.
		expect(seen.at(-1)?.[1] ?? 0, "the simulation went on").toBeGreaterThan(seen[0]?.[1] ?? 0);
	});
});

describe("a Body Points buffer, on WebGPU", () => {
	/** The capture's centre as a place: x from the picture, and y from the Body Point's y, up. */
	const CAPTURE = `(async () => {
		const bitmap = await createImageBitmap(await window.wgn.preview.captureFrame());
		const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
		const context = canvas.getContext("2d", { willReadFrequently: true });
		context.drawImage(bitmap, 0, 0);
		const { data } = context.getImageData(bitmap.width >> 1, bitmap.height >> 1, 1, 1);
		const linear = (byte) => { const c = byte / 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
		return JSON.stringify([linear(data[0]) * ${String(WIDTH)}, (1 - linear(data[1])) * ${String(HEIGHT)}]);
	})()`;

	beforeAll(async () => {
		if (!preview) throw new Error("no preview");
		editor = await openEditor(preview.origin, { renderer: "webgpu" }, "/editor?test-handles");
		views.push(editor);
		await editor.evaluate(`(() => { ${HOOKS} })()`);
	});

	test("a colour read from the index tip's element gives the tip, live and played back", async () => {
		await upload(
			editor,
			await project(
				[
					node("out", "frag-output"),
					node("cam", "webcam", { settings: { mirror: "off" } }),
					node("bt", "body_tracking", {
						settings: { hands: "on", body: "off", face: "off", quality: "lite" },
						values: { smoothing: 0 },
					}),
					node("pts", "body_points", { settings: { set: "righthand" } }),
					node("read", "read-buffer", { values: { index: 8 } }),
				],
				[
					["cam", "texture", "bt", "texture"],
					["bt", "tracking", "pts", "tracking"],
					["pts", "points", "read", "buffer"],
					["read", "value", "out", "color"],
				],
			),
		);
		const where = () => evaluateJson<number[]>(editor, CAPTURE);
		const nearTip = (place: number[]) =>
			[expectedPlace(false), expectedPlace(false, rightOffset)].some(
				(p) =>
					Math.abs((place[0] ?? 0) - p.x) <= TOLERANCE_PX &&
					Math.abs((place[1] ?? 0) - p.y) <= TOLERANCE_PX,
			);
		// Live: the capture's centre is a tip of the clip, once the tracker has a result.
		let live: number[] = [];
		for (let i = 0; i < 300; i++) {
			live = await where();
			if (nearTip(live)) break;
			await new Promise((resolve) => setTimeout(resolve, 200));
		}
		expect(nearTip(live), `the live capture's centre ${JSON.stringify(live)}`).toBe(true);

		const id = await record(() => Promise.resolve());
		await editor.evaluate(`window.wgn.preview.playRecording(${JSON.stringify(id)})`);
		const played: number[][] = [];
		for (let i = 0; i < 8; i++) {
			played.push(await where());
			await new Promise((resolve) => setTimeout(resolve, 200));
		}
		const answering = played.filter(nearTip).length;
		expect(answering, `played back: ${JSON.stringify(played)}`).toBeGreaterThan(
			played.length / 2,
		);
		await editor.evaluate(`window.wgn.preview.playRecording(undefined)`);
	});
});
