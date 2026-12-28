/**
 * Recording live values and playing them back, in the editor's preview, driven from the page
 * through `window.wgn` (`/editor?test-handles`) as there are no controls yet. The project steps
 * one frame for each animation frame (not real time), so a frame's number is its time.
 *
 * The first project has a simulation: `acc` grows by the pointer's x each frame, and a press adds
 * to it, so a frame depends on every frame before it. It paints `acc` in red, the pointer's x in
 * green and whether the left button is down in blue. Every picture the page presents is recorded
 * with the project time it was drawn at. Chrome runs with its fake camera for the second project,
 * which shows the camera's picture plus the pointer's x in red; the machine's own camera is never
 * opened.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { join } from "node:path";

import { type GraphProject, packBundle, unpackBundle } from "$core";

import {
	clickText,
	evaluateJson,
	openEditor,
	openMenuWith,
	pickBundle,
	type Preview,
	REPLACE_QUESTION_SHOWN,
	startPreview,
	waitFor,
	waitForPicture,
} from "./harness";

// Before any browser starts: the launcher passes these on to Chrome.
process.env.WGN_CHROME_FLAGS = "--use-fake-device-for-media-stream --use-fake-ui-for-media-stream";

setDefaultTimeout(180_000);

const ROOT = join(import.meta.dir, "../../..");
const PREVIEW = '[aria-label="Preview"] canvas';
const SIZE = { width: 192, height: 108 };

type GraphNode = { id: string; type: string; data: object; position: { x: number; y: number } };
type Link = [string, string, string, string];

const node = (id: string, type: string, data: object = {}): GraphNode => ({
	id,
	type,
	data,
	position: { x: 0, y: 0 },
});

/** A project made on `cursor-live`'s settings, stepping a frame for each animation frame. */
async function project(nodes: GraphNode[], links: Link[]): Promise<GraphProject> {
	const fixture = JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu/cursor-live/project.json")).text(),
	) as GraphProject;
	const root = fixture.definitions.__root__;
	if (!root) throw new Error("the fixture has no root");
	root.nodes = nodes;
	root.edges = links.map(([source, sourceHandle, target, targetHandle], i) => ({
		id: String(i),
		source,
		sourceHandle,
		target,
		targetHandle,
	}));
	fixture.settings = {
		...fixture.settings,
		canvas: { ...SIZE, followPreview: false },
		timing: { fps: 60, realtime: false },
	} as GraphProject["settings"];
	return fixture;
}

const simulation = () =>
	project(
		[
			node("out", "frag-output"),
			node("cursor", "cursor"),
			node("split", "separate-vector"),
			node("state", "simulation-input", { values: { acc: 0 }, pairedOutput: "stateEnd" }),
			node("stateEnd", "simulation-output", {
				values: { skip: false },
				items: [{ id: "acc", label: "Acc", type: "f32" }],
			}),
			node("step", "mul"),
			node("bump", "switch", { values: { false: 0, true: 0.1 } }),
			node("next", "add"),
			node("held", "switch", { values: { false: 0, true: 1 } }),
			node("color", "declare", {
				values: { w: 1, x: 0, y: 0, z: 0 },
				types: { declare: "vec4f" },
			}),
		],
		[
			["cursor", "position", "split", "v"],
			["split", "x", "step", "operands"],
			["state", "delta-time", "step", "operands"],
			["cursor", "left_pressed", "bump", "condition"],
			["state", "acc", "next", "operands"],
			["step", "result", "next", "operands"],
			["bump", "result", "next", "operands"],
			["next", "result", "stateEnd", "acc"],
			["stateEnd", "acc", "color", "x"],
			["split", "x", "color", "y"],
			["cursor", "left_down", "held", "condition"],
			["held", "result", "color", "z"],
			["color", "value", "out", "color"],
		],
	);

const READ = { values: { extension: 0, interpolation: 1, level: 0 } };

/** The camera's picture, with the pointer's x added to its red. */
const camera = () =>
	project(
		[
			node("out", "frag-output"),
			node("cam", "webcam", { settings: { mirror: "off" } }),
			node("read", "sample-texture", READ),
			node("cursor", "cursor"),
			node("split", "separate-vector"),
			node("mark", "declare", {
				values: { w: 1, x: 0, y: 0, z: 0 },
				types: { declare: "vec4f" },
			}),
			node("sum", "add"),
		],
		[
			["cam", "texture", "read", "texture"],
			["cursor", "position", "split", "v"],
			["split", "x", "mark", "x"],
			["read", "color", "sum", "operands"],
			["mark", "value", "sum", "operands"],
			["sum", "result", "out", "color"],
		],
	);

/**
 * Notes, in `window.__frames`, what the preview's 2D canvas (what a WebGL 2 renderer presents
 * with) shows: after each frame the test steps, and otherwise each picture `drawImage` gives the
 * canvas `window.__isTarget(canvas)` says is the one watched. A note is the project time, the
 * centre pixel, the pixels at an eighth and seven eighths of the width and the sum of a grid of
 * them. Also the listeners on the window a cursor needs (`window.__listening`), the
 * requests for a camera and its live tracks, and `window.__drive`, which moves the pointer over
 * the canvas for a number of frames the test steps: a press at 20 held to 28, a click that is down and
 * up in one task at 45, two of them at 60.
 */
const RECORD = `window.__frames = [];
window.__isTarget = () => false;
window.__drawn = [];
window.__watchDraws = () => {
	const preview = window.wgn.preview;
	if (preview.__watched) return;
	preview.__watched = true;
	const draw = preview.draw.bind(preview);
	preview.draw = (frame) => {
		window.__drawn.push(frame.time);
		const done = draw(frame);
		if (done) window.__inFlight.push(done);
		return done;
	};
};
/** Notes what canvas shows, with the project's time. */
const note = (canvas, context) => {
	const w = canvas.width, h = canvas.height;
	const at = (x, y) => [...context.getImageData(x, y, 1, 1).data].slice(0, 3);
	let sum = 0;
	for (let i = 0; i < 8; i++) for (let j = 0; j < 8; j++) sum += at(((i + 0.5) * w / 8) | 0, ((j + 0.5) * h / 8) | 0).reduce((a, b) => a + b, 0);
	window.__frames.push([window.wgn.preview.time, ...at(w >> 1, h >> 1), ...at(w >> 3, h >> 1), ...at((7 * w) >> 3, h >> 1), sum]);
};
const draw = CanvasRenderingContext2D.prototype.drawImage;
CanvasRenderingContext2D.prototype.drawImage = function (...args) {
	const result = draw.apply(this, args);
	const canvas = this.canvas;
	if (!window.__manual && canvas.width > 0 && window.__isTarget(canvas)) note(canvas, this);
	return result;
};
const WATCHED = /^(pointer|wheel|blur)/;
const listeners = new Set();
const add = EventTarget.prototype.addEventListener;
EventTarget.prototype.addEventListener = function (type, callback, options) {
	if (this === window && WATCHED.test(type)) listeners.add(type + ":" + String(callback));
	return add.call(this, type, callback, options);
};
const remove = EventTarget.prototype.removeEventListener;
EventTarget.prototype.removeEventListener = function (type, callback, options) {
	if (this === window && WATCHED.test(type)) listeners.delete(type + ":" + String(callback));
	return remove.call(this, type, callback, options);
};
window.__listening = () => listeners.size;
window.__asked = 0;
window.__streams = [];
const devices = navigator.mediaDevices;
const real = devices.getUserMedia.bind(devices);
devices.getUserMedia = async (constraints) => {
	window.__asked += 1;
	const stream = await real(constraints);
	window.__streams.push(stream);
	return stream;
};
window.__open = () => window.__streams.flatMap((s) => s.getTracks()).filter((t) => t.readyState === "live").length;
window.__pointer = (type, x, y, buttons) => window.dispatchEvent(new PointerEvent(type, { clientX: x, clientY: y, buttons, isPrimary: true, pointerType: "mouse", bubbles: true, cancelable: true }));
window.__input = (n) => {
	const box = window.__box;
	const y = (box.top + box.bottom) / 2;
	const x = box.left + box.width * (0.15 + 0.3 * (1 + Math.sin(n / 9 + window.__phase)) / 2);
	const click = () => { window.__pointer("pointerdown", x, y, 1); window.__pointer("pointerup", x, y, 0); };
	window.__pointer("pointermove", x, y, n >= 20 && n < 28 ? 1 : 0);
	if (n === 20) window.__pointer("pointerdown", x, y, 1);
	if (n === 28) window.__pointer("pointerup", x, y, 0);
	if (n === 45) click();
	if (n === 60) { click(); click(); }
};
window.__drive = (count, phase) => {
	window.__box = document.querySelector(${JSON.stringify(PREVIEW)}).getBoundingClientRect();
	window.__phase = phase;
	window.__count = count;
	window.__n = 0;
	window.__moving = true;
};
/** Moves the pointer as __drive does, a step for each of the browser's own frames. */
window.__driveLive = (count, phase) => {
	window.__drive(count, phase);
	window.__moving = false;
	let n = 0;
	const step = () => { window.__input(n); n += 1; if (n < count) requestAnimationFrame(step); };
	requestAnimationFrame(step);
};
// The animation frames are the test's: a frame is the page's callbacks run with a timestamp
// 1000 / 60 ms after the last (or the given gap), with the pointer's events for it first, and
// the GPU's work for the frames the player drew awaited before the next one. Only the frames of
// a take (between __enter and __leave) are stepped; the rest of the page keeps the browser's.
window.__manual = false;
window.__now = 0;
window.__pending = new Map();
window.__inFlight = [];
const nativeRequest = window.requestAnimationFrame.bind(window);
const nativeCancel = window.cancelAnimationFrame.bind(window);
let nextId = 1;
const arm = (id, entry) => {
	entry.native = nativeRequest((time) => { window.__pending.delete(id); entry.cb(time); });
};
window.requestAnimationFrame = (cb) => {
	const id = nextId++;
	const entry = { cb, native: undefined };
	window.__pending.set(id, entry);
	if (!window.__manual) arm(id, entry);
	return id;
};
window.cancelAnimationFrame = (id) => {
	const entry = window.__pending.get(id);
	if (!entry) return;
	window.__pending.delete(id);
	if (entry.native !== undefined) nativeCancel(entry.native);
};
/** Starts a take: the frames the page has asked for are the test's from now on, and the player stops. */
window.__enter = () => {
	window.__manual = true;
	for (const entry of window.__pending.values()) {
		if (entry.native === undefined) continue;
		nativeCancel(entry.native);
		entry.native = undefined;
	}
	window.wgn.preview.pause();
};
/** Ends the take: the frames it left waiting go back to the browser. */
window.__leave = () => {
	window.__manual = false;
	for (const [id, entry] of window.__pending) if (entry.native === undefined) arm(id, entry);
};
window.__frame = async (gap = 1000 / 60) => {
	window.__now += gap;
	if (window.__moving) {
		window.__input(window.__n);
		window.__n += 1;
		if (window.__n >= window.__count) window.__moving = false;
	}
	for (const [id, entry] of [...window.__pending]) {
		if (entry.native !== undefined || !window.__pending.has(id)) continue;
		window.__pending.delete(id);
		entry.cb(window.__now);
	}
	await window.__noted();
};
/** Resolves once the frames drawn so far are on the canvas. */
window.__settled = async () => {
	await Promise.all(window.__inFlight.splice(0));
	await new Promise((resolve) => setTimeout(resolve));
};
/**
 * Notes what the canvas shows once the frame stepped to is drawn. Read from the canvas and not as
 * the page copies to it, since a frame like the one shown isn't presented again.
 */
window.__noted = async () => {
	await window.__settled();
	if (window.__frames.at(-1)?.[0] === window.wgn.preview.time) return;
	const canvas = document.querySelector(${JSON.stringify(PREVIEW)});
	note(canvas, canvas.getContext("2d"));
};
window.__runFrames = async (count) => {
	for (let i = 0; i < count; i++) await window.__frame();
};
/** Steps frames until the playback is at seconds; a frame in stalls is 120 ms after the last. */
window.__runUntil = async (seconds, stalls = []) => {
	for (let i = 0; window.wgn.preview.time < seconds; i++) {
		if (i > 100000) throw new Error("the playback did not reach " + seconds);
		await window.__frame(stalls.includes(i) ? 120 : 1000 / 60);
	}
};`;

type Frame = number[];

let preview: Preview | undefined;
let editor: Bun.WebView;
const wgn = (code: string) => `(async () => { ${code} })()`;
const run = (code: string) => editor.evaluate(wgn(code));
const json = <T>(code: string) =>
	evaluateJson<T>(editor, wgn(`return JSON.stringify(await (async () => { ${code} })())`));
const frames = () => json<Frame[]>(`return window.__frames`);

async function open() {
	editor = await openEditor(
		preview?.origin ?? "",
		{ renderer: "webgl2" },
		"/editor?test-handles",
	);
	await editor.evaluate(`(() => { ${RECORD} })()`);
	await editor.evaluate(
		`window.__isTarget = (canvas) => canvas.matches(${JSON.stringify(PREVIEW)})`,
	);
}

async function upload(bundle: Uint8Array) {
	const asked = await pickBundle(editor, Buffer.from(bundle).toString("base64"), async () => {
		await openMenuWith(editor, '[role="menubar"] button', "File", "Upload");
		await clickText(editor, '[role="menuitem"]', "Upload");
	});
	if (asked) await clickText(editor, '[role="alertdialog"] button', "Replace");
	await waitFor(
		editor,
		`!document.querySelector('[role="menu"], [role="alertdialog"], [role="menubar"] [aria-expanded="true"]') && !${REPLACE_QUESTION_SHOWN}`,
		"the menu closed",
	);
}

const uploadProject = async (made: GraphProject) =>
	upload(packBundle({ kind: "project", json: JSON.stringify(made), files: [] }));

beforeAll(async () => {
	preview = await startPreview();
	await open();
});

afterAll(async () => {
	await preview?.stop();
	editor.close();
});

/** What a take left: the recording's id, the frames presented and the project times drawn, up to its end. */
type Take = { id: string; seen: Frame[]; drawn: number[] };

/** Stops the recording in the page and reads back what it holds, up to its end. */
async function finishRecording(): Promise<Take> {
	const id = await json<string | null>(
		`const asset = await window.wgn.preview.stopRecording((bytes) => window.wgn.graph.addRecording(bytes)); return asset?.id ?? null;`,
	);
	if (!id) throw new Error("nothing was recorded");
	// The page keeps drawing until the recording is saved: only the frames up to its end are in it.
	const duration = await json<number>(
		`return window.wgn.graph.assets.find((a) => a.id === ${JSON.stringify(id)}).duration`,
	);
	const seen = (await frames()).filter((f) => (f[0] ?? 0) <= duration + 1e-9);
	return { id, seen, drawn: (await drawnSince()).filter((t) => t <= duration + 1e-9) };
}

/**
 * Records `count` frames of pointer movement, each stepped by the test (see `__frame`), and
 * returns what was presented and the recording's id.
 */
async function record(count: number, phase = 0): Promise<Take> {
	await run(
		`await window.__enter(); window.__watchDraws(); await window.__settled(); window.__drawn.length = 0; window.__frames.length = 0; window.wgn.preview.startRecording(); await window.__noted(); window.__drive(${String(count)}, ${String(phase)}); await window.__runFrames(${String(count)});`,
	);
	const take = await finishRecording();
	await run(`window.__leave();`);
	return take;
}

/**
 * Records the webcam's picture for `seconds` of project time with the pointer moving, as the
 * browser plays it: the camera is live, so the test waits for the time rather than stepping frames.
 */
async function recordLive(seconds: number): Promise<Take> {
	await run(
		`window.__watchDraws(); window.__drawn.length = 0; window.__frames.length = 0; window.wgn.preview.startRecording(); window.__driveLive(10_000, 0);`,
	);
	await waitForPicture(
		editor,
		`window.wgn.preview.time >= ${String(seconds)}`,
		"the recording to reach its end",
		60_000,
	);
	return finishRecording();
}

/**
 * Plays recording `id` from the start until it is `seconds` past, stepped by the test, and pauses
 * it; returns what was shown. `drive` moves the pointer for that many frames, and `stalls` are the
 * frames that come 120 ms after the last.
 */
async function replay(
	id: string,
	seconds: number,
	drive?: number,
	stalls: number[] = [],
): Promise<Frame[]> {
	await run(
		`await window.__enter(); window.__watchDraws(); await window.__settled(); window.__drawn.length = 0; window.__frames.length = 0; ${drive === undefined ? "" : `window.__drive(${String(drive)}, 2.5);`} await window.wgn.preview.playRecording(${JSON.stringify(id)}); await window.__noted(); await window.__runUntil(${String(seconds)}, ${JSON.stringify(stalls)}); window.wgn.preview.pause(); window.__leave();`,
	);
	return frames();
}

/** Plays recording `id` in real time until it is `seconds` past, and returns what was presented. */
async function replayLive(id: string, seconds: number): Promise<Frame[]> {
	await run(
		`window.__watchDraws(); window.__drawn.length = 0; window.__frames.length = 0; await window.wgn.preview.playRecording(${JSON.stringify(id)});`,
	);
	await waitForPicture(
		editor,
		`window.wgn.preview.time >= ${String(seconds)}`,
		"the recording to play",
		60_000,
	);
	return frames();
}

/** The project times of the frames the player drew since it last started from 0. */
async function drawnSince(): Promise<number[]> {
	const all = await json<number[]>(`return window.__drawn`);
	return all.slice(Math.max(0, all.lastIndexOf(0)));
}

/**
 * Throws unless `played` has every frame of `seen` up to its last one, the same in every pixel
 * read, frame 0 included, and no frame that `seen` doesn't have.
 */
function sameFrames(seen: Frame[], played: Frame[]) {
	const end = Math.min(
		Math.max(...played.map((f) => f[0] ?? 0)),
		Math.max(...seen.map((f) => f[0] ?? 0)),
	);
	const within = (list: Frame[]) => list.filter((f) => (f[0] ?? 0) <= end + 1e-9);
	const pairs = shared(within(seen), within(played));
	expect(pairs.length, "the frames played that were recorded").toBe(within(seen).length);
	expect(pairs.length, "the frames played that were recorded").toBe(within(played).length);
	for (const [a, b] of pairs) expect(b, `the frame at ${String(a[0])}`).toEqual(a);
}

/** The frames of `seen` that `played` also has, by time, as pairs. */
function shared(seen: Frame[], played: Frame[]): [Frame, Frame][] {
	const byTime = new Map(played.map((f) => [(f[0] ?? 0).toFixed(6), f]));
	return seen.flatMap((f): [Frame, Frame][] => {
		const other = byTime.get((f[0] ?? 0).toFixed(6));
		return other ? [[f, other]] : [];
	});
}

/**
 * Each frame of `played` with the frame of `seen` nearest to it in time, when that is within a
 * frame: a camera's picture is only drawn when the machine allows, so the times don't all match.
 */
function nearest(seen: Frame[], played: Frame[]): [Frame, Frame][] {
	const pairs: [Frame, Frame][] = [];
	for (const b of played) {
		let best: Frame | undefined;
		for (const a of seen) {
			if (
				best === undefined ||
				Math.abs((a[0] ?? 0) - (b[0] ?? 0)) < Math.abs((best[0] ?? 0) - (b[0] ?? 0))
			)
				best = a;
		}
		if (best !== undefined && Math.abs((best[0] ?? 0) - (b[0] ?? 0)) <= 1 / 60 + 1e-9)
			pairs.push([best, b]);
	}
	return pairs;
}

/** The project time from the first frame to the last of `list`, or 0 for none. */
function timeSpan(list: Frame[]): number {
	const times = list.map((f) => f[0] ?? 0);
	return times.length === 0 ? 0 : Math.max(...times) - Math.min(...times);
}

describe("the values of a recording", () => {
	let id = "";
	let seen: Frame[] = [];
	let recorded: number[] = [];

	test("recording starts the project from 0 and a playback draws exactly the frames that were recorded", async () => {
		await uploadProject(await simulation());
		await waitForPicture(editor, `window.__frames.length > 3`, "the first frames");
		// Somewhere else in time first, so that recording has to start again.
		await run(`window.wgn.preview.seek(1);`);
		const made = await record(100);
		({ id, seen, drawn: recorded } = made);
		expect(recorded[0]).toBe(0);
		expect(seen.length).toBeGreaterThan(30);
		// The pointer moved, a press and three clicks were seen: red (the simulation) went up.
		const blue = seen.map((f) => f[3] ?? 0);
		expect(Math.max(...blue)).toBe(255);
		expect(Math.max(...seen.map((f) => f[1] ?? 0))).toBeGreaterThan(40);

		// Played back with the pointer moving somewhere else entirely: the devices aren't listened to.
		const listening = await json<number>(`return window.__listening()`);
		expect(listening).toBeGreaterThan(0);
		const played = await replay(id, 1.9, 60);
		const during = await json<number>(`return window.__listening()`);
		expect(during).toBe(0);
		// The pointer's x (green) and whether a button is down (blue) are the recorded ones, wherever
		// the pointer really was.
		const pointer = shared(seen, played);
		expect(pointer.length).toBeGreaterThan(5);
		for (const [a, b] of pointer) {
			expect([b[2], b[3]], `the pointer at ${String(a[0])}`).toEqual([a[2], a[3]]);
		}
		expect(played.at(-1)?.[3]).toBe(0);

		// Played again: the playback draws the times the recording drew, and every frame it presents
		// is the recorded one, in every pixel read.
		const quiet = await replay(id, 1.9);
		// The recording ends where its last frame is; the playback goes on after it.
		const end = recorded.at(-1) ?? 0;
		expect((await drawnSince()).filter((t) => t <= end + 1e-9)).toEqual(recorded);
		sameFrames(seen, quiet);
		// Past the end of the recording the buttons are up.
		expect(quiet.at(-1)?.[3]).toBe(0);
	});

	test("a late frame is skipped by the player's clock, and the values are still the recorded ones", async () => {
		// Stalls of 120 ms at the 30th and 72nd frames of a playback: the player's clock catches up
		// by skipping the frames it was late for, and the simulation takes the longer step for them,
		// as for any project that reads the time between frames. Two playbacks with the same stalls
		// draw the same frames, in every pixel read, and the pointer's x is the recorded one.
		const stalls = [30, 72];
		const played = await replay(id, 1.7, undefined, stalls);
		const drawn = await drawnSince();
		const jumps = drawn.filter((t, i) => i > 0 && t - (drawn[i - 1] ?? 0) > 3 / 60 && t > 0.4);
		expect(jumps.length, "the stalls made the clock skip frames").toBeGreaterThanOrEqual(2);
		expect(played.length).toBeGreaterThan(15);
		expect(await replay(id, 1.7, undefined, stalls)).toEqual(played);
		expect(await drawnSince()).toEqual(drawn);
		const pairs = shared(seen, played);
		expect(pairs.length).toBeGreaterThan(15);
		for (const [a, b] of pairs) {
			expect(b[2], `the pointer at ${String(a[0])}`).toBe(a[2]);
		}
	});

	test("stopping a playback gives the devices back", async () => {
		await run(`await window.wgn.preview.playRecording(undefined); window.wgn.preview.play();`);
		await waitFor(editor, `window.__listening() > 0`, "the listeners back");
		expect(await json<unknown>(`return window.wgn.preview.replaying`)).toBeNull();
	});

	test("a video export from it has the pointer where it was, and no press is lost at half the rate", async () => {
		const fps = 30;
		const seconds = 1.5;
		const size = await json<{ width: number; height: number }>(
			`return window.wgn.preview.output.size`,
		);
		expect(size).toEqual(SIZE);
		const url = await json<string>(
			`const blob = await window.wgn.encodeVideo(window.wgn.preview, { format: "webm", quality: "high", recording: ${JSON.stringify(id)}, start: 0, duration: ${String(seconds)}, fps: ${String(fps)} });
			window.__video = URL.createObjectURL(blob);
			return window.__video;`,
		);
		expect(url).toStartWith("blob:");
		// Each frame of the video, as the browser plays it: green is the pointer's x, red the simulation.
		const pixels = await json<number[][]>(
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
			return out;`,
		);
		expect(pixels.length).toBe(45);
		// The recorded frame at or before each video frame's time.
		let worstGreen = 0;
		for (const [k, pixel] of pixels.entries()) {
			const time = k / fps;
			const before = seen.findLast((f) => (f[0] ?? 0) <= time + 1e-6);
			if (!before) continue;
			worstGreen = Math.max(worstGreen, Math.abs((pixel[1] ?? 0) - (before[2] ?? 0)));
		}
		expect(worstGreen).toBeLessThan(12);
		// The simulation integrates the same pointer and the same three presses and a click, at half the rate.
		const last = seen.findLast((f) => (f[0] ?? 0) <= (pixels.length - 1) / fps);
		expect(Math.abs((pixels.at(-1)?.[0] ?? 0) - (last?.[1] ?? 0))).toBeLessThan(14);
		// Without a press seen, the end would be 25 steps of 255 * 0.1 lower than it is.
		expect(pixels.at(-1)?.[0] ?? 0).toBeGreaterThan(60);
	});

	test("a damaged recording is refused with its reason, and a frame image takes the recording that plays", async () => {
		await run(
			`const bytes = new Uint8Array(await window.wgn.graph.assetFiles.get(${JSON.stringify(id)}).arrayBuffer());
			bytes[bytes.length - 30] ^= 8;
			window.wgn.graph.assetFiles.set("broken", new Blob([bytes]));
			window.wgn.graph.apply({ kind: "addAsset", args: { asset: { ...window.wgn.graph.asset(${JSON.stringify(id)}), id: "broken", name: "Broken", file: "assets/recordings/broken.wgrec", hash: "0".repeat(64) } } });`,
		);
		const message = await json<string>(
			`try { await window.wgn.preview.playRecording("broken"); return ""; } catch (error) { return String(error.message); }`,
		);
		expect(message).toContain("The recording can't be read");
		expect(message).toContain("damaged");
		expect(await json<unknown>(`return window.wgn.preview.replaying`)).toBeNull();

		// A rendered frame while the recording plays: the pixel of a frame in the middle of it.
		await run(
			`await window.wgn.preview.playRecording(${JSON.stringify(id)}); window.wgn.preview.pause();`,
		);
		const target = seen.find((f) => (f[0] ?? 0) >= 0.9) ?? [];
		const rendered = await json<number[]>(
			`const blob = await window.wgn.renderFrame(window.wgn.preview, ${String(target[0])}, { width: ${String(SIZE.width)}, height: ${String(SIZE.height)} }, 60);
			const bitmap = await createImageBitmap(blob);
			const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
			const context = canvas.getContext("2d", { willReadFrequently: true });
			context.drawImage(bitmap, 0, 0);
			return [...context.getImageData(bitmap.width >> 1, bitmap.height >> 1, 1, 1).data].slice(0, 3);`,
		);
		// Read back through a PNG and another canvas, which can differ in the last step.
		for (const [c, value] of rendered.entries()) {
			expect(Math.abs(value - (target[1 + c] ?? 0))).toBeLessThanOrEqual(2);
		}
		await run(`await window.wgn.preview.playRecording(undefined);`);
	});
});

describe("the webcam pictures of a recording", () => {
	let id = "";
	let seen: Frame[] = [];

	test("are kept while the page lives, play back in place of the camera and are compressed as they come", async () => {
		await run(`await window.wgn.preview.playRecording(undefined); window.wgn.preview.play();`);
		await uploadProject(await camera());
		await waitForPicture(
			editor,
			`window.__asked >= 1 && window.__open() >= 1`,
			"the camera open",
			60_000,
		);
		// The pictures noted until now are of the project before.
		await run(`window.__frames.length = 0;`);
		await waitForPicture(
			editor,
			`new Set(window.__frames.map((f) => f.at(-1))).size >= 3 && window.__frames.at(-1).at(-1) > 0`,
			"the camera's picture moving",
			30_000,
		);
		expect(await json<number>(`return window.__asked`)).toBe(1);
		({ id, seen } = await recordLive(1.5));
		expect(
			await json<boolean>(`return window.wgn.preview.pictures.has(${JSON.stringify(id)})`),
		).toBe(true);
		expect(await json<number>(`return window.wgn.preview.pictures.bytes`)).toBeGreaterThan(
			1000,
		);
		expect(await json<unknown>(`return window.wgn.preview.recordingNotice`)).toBeNull();

		expect(
			await json<unknown>(
				`return window.wgn.recordingNotes(window.wgn.preview, ${JSON.stringify(id)})`,
			),
		).toEqual({ picturesGone: false });
		const asked = await json<number>(`return window.__asked`);
		const played = await replayLive(id, 1.3);
		// No camera is open while the recording plays, and none was asked for.
		expect(await json<number>(`return window.__open()`)).toBe(0);
		expect(await json<number>(`return window.__asked`)).toBe(asked);
		expect(await json<unknown>(`return window.wgn.preview.replaying?.pictures`)).toBe(true);

		// The pictures of each frame are the ones recorded, as far as compressing them allows.
		const pairs = nearest(seen, played).filter(([a]) => (a[0] ?? 0) > 0.5);
		expect(timeSpan(pairs.map(([a]) => a))).toBeGreaterThan(0.5);
		const distinct = new Set(pairs.map(([, b]) => b.at(-1))).size;
		expect(distinct).toBeGreaterThan(3);
		for (const [a, b] of pairs) {
			const gap = Math.abs((a.at(-1) ?? 0) - (b.at(-1) ?? 0)) / Math.max(1, a.at(-1) ?? 1);
			expect(gap, `the picture at ${String(a[0])}`).toBeLessThan(0.08);
		}
		await run(`await window.wgn.preview.playRecording(undefined);`);
		// The camera comes back for the live picture.
		await waitFor(editor, `window.__open() >= 1`, "the camera open again");
	});

	test("are gone after a reload, and the values and the export say so", async () => {
		// The project and the recording's file, as a saved bundle holds them.
		const parts = await json<{ project: string; path: string; data: string }>(
			`window.wgn.graph.apply({ kind: "markSaved" });
			const asset = window.wgn.graph.assets.find((a) => a.id === ${JSON.stringify(id)});
			const bytes = new Uint8Array(await window.wgn.graph.assetFiles.get(${JSON.stringify(id)}).arrayBuffer());
			return { project: window.wgn.graph.getProjectJson(), path: asset.file, data: bytes.toBase64() };`,
		);
		editor.close();
		await open();
		const bundle = packBundle({
			kind: "project",
			json: parts.project,
			files: [[parts.path, Uint8Array.fromBase64(parts.data)]],
		});
		expect(unpackBundle(bundle, "project").file(parts.path)?.length).toBeGreaterThan(100);
		await upload(bundle);
		await waitForPicture(editor, `window.__frames.length > 3`, "the first frames");
		expect(
			await json<boolean>(`return window.wgn.preview.pictures.has(${JSON.stringify(id)})`),
		).toBe(false);
		const asked = await json<number>(`return window.__asked`);
		const played = await replayLive(id, 1.3);
		expect(await json<unknown>(`return window.wgn.preview.replaying?.pictures`)).toBe(false);
		expect(
			await json<unknown>(
				`return window.wgn.recordingNotes(window.wgn.preview, ${JSON.stringify(id)})`,
			),
		).toEqual({ picturesGone: true });
		// The camera is transparent: only the pointer's x, in red, shows (between a sixth and a half
		// of the width, which is 100 to 190 once encoded), and it moves as it did.
		const after = played.filter((f) => (f[0] ?? 0) > 0.3);
		expect(timeSpan(after)).toBeGreaterThan(0.5);
		expect(after.every((f) => f[2] === 0 && f[3] === 0)).toBe(true);
		expect(Math.min(...after.map((f) => f[1] ?? 0))).toBeGreaterThan(90);
		expect(Math.max(...after.map((f) => f[1] ?? 0))).toBeLessThan(190);
		expect(new Set(after.map((f) => f[1])).size).toBeGreaterThan(3);
		expect(await json<number>(`return window.__asked`)).toBe(asked);
		expect(await json<number>(`return window.__open()`)).toBe(0);
	});
});
