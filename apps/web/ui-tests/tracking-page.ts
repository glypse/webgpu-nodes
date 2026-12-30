/**
 * What the body tracking UI tests share: the clip of Chrome's fake camera (MediaPipe's test
 * picture, made into a JPEG in a browser), the tracking graph of a Webcam feeding a Body Tracking,
 * the page's counts of workers and camera tracks, and where the index tip shows in the preview.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import { type GraphProject, packBundle } from "$core";

import {
	absorbFirstReload,
	chromeBackend,
	clickText,
	evaluateJson,
	openMenuWith,
	pickBundle,
	REPLACE_QUESTION_SHOWN,
	waitFor,
} from "./harness";

export const ROOT = join(import.meta.dir, "../../..");
export const PREVIEW = '[aria-label="Preview"] canvas';
/** The index tip of the right hand, in pixels of the 640 by 480 picture, and the mirror's x. */
export const TIP = { x: 217.3, y: 96.8 };
export const WIDTH = 640;
export const HEIGHT = 480;
export const TOLERANCE_PX = 12;

/**
 * The picture fitted to the left of a 640 by 480 canvas on black, as a JPEG, and the same at the
 * right: `rightOffset` is where the right one's left edge is, so its tip is `TIP.x + rightOffset`.
 */
export async function letterboxed(
	picture: string,
	origin: string,
): Promise<{ left: string; right: string; rightOffset: number }> {
	const view = new Bun.WebView({
		width: 800,
		height: 600,
		backend: await chromeBackend(),
	});
	try {
		await absorbFirstReload(view, origin);
		const code = `(async () => {
			const bytes = Uint8Array.from(atob(${JSON.stringify(picture)}), (c) => c.charCodeAt(0));
			const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/jpeg" }));
			const scale = Math.min(${String(WIDTH)} / bitmap.width, ${String(HEIGHT)} / bitmap.height);
			const w = bitmap.width * scale;
			const h = bitmap.height * scale;
			const encode = async (x) => {
				const canvas = new OffscreenCanvas(${String(WIDTH)}, ${String(HEIGHT)});
				const context = canvas.getContext("2d");
				context.fillStyle = "#000";
				context.fillRect(0, 0, ${String(WIDTH)}, ${String(HEIGHT)});
				context.drawImage(bitmap, x, 0, w, h);
				const jpeg = new Uint8Array(await (await canvas.convertToBlob({ type: "image/jpeg", quality: 0.95 })).arrayBuffer());
				let text = "";
				for (const byte of jpeg) text += String.fromCharCode(byte);
				return btoa(text);
			};
			return JSON.stringify({ left: await encode(0), right: await encode(${String(WIDTH)} - w), rightOffset: ${String(WIDTH)} - w });
		})()`;
		const made: unknown = await view.evaluate(code);
		if (typeof made !== "string") throw new Error("the browser made no JPEG");
		return JSON.parse(made) as { left: string; right: string; rightOffset: number };
	} finally {
		view.close();
	}
}

/** The clip's first picture's base64 JPEG, from the fixture, as `letterboxed` takes it. */
export async function fixturePicture(name: string): Promise<string> {
	return Buffer.from(
		await Bun.file(join(ROOT, "fixtures/assets/images", name)).arrayBuffer(),
	).toString("base64");
}

export type GraphNode = {
	id: string;
	type: string;
	data: object;
	position: { x: number; y: number };
};
export type Link = [string, string, string, string];

export const node = (id: string, type: string, data: object = {}): GraphNode => ({
	id,
	type,
	data,
	position: { x: 0, y: 0 },
});

/** A project on `cursor-live`'s settings with these nodes, side by side so the screenshots show each. */
export async function project(nodes: GraphNode[], links: Link[]): Promise<GraphProject> {
	const fixture = JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu/cursor-live/project.json")).text(),
	) as GraphProject;
	const root = fixture.definitions.__root__;
	if (!root) throw new Error("the fixture has no root");
	root.nodes = nodes.map((made, i) => ({ ...made, position: { x: i * 320, y: 0 } }));
	root.edges = links.map(([source, sourceHandle, target, targetHandle], i) => ({
		id: String(i),
		source,
		sourceHandle,
		target,
		targetHandle,
	}));
	return fixture;
}

/**
 * The tracking graph: a Webcam feeds a Body Tracking with hands only, and the Body Point's `point`
 * (the index tip of the right hand by default) paints x red, y green and its depth blue.
 */
export const tracked = (
	mirror: "on" | "off",
	options: {
		drawn?: boolean;
		smoothing?: number;
		blue?: number;
		point?: string;
		quality?: string;
	} = {},
) => {
	const nodes = [
		node("out", "frag-output"),
		node("cam", "webcam", { settings: { mirror } }),
		node("bt", "body_tracking", {
			settings: { hands: "on", body: "off", face: "off", quality: options.quality ?? "lite" },
			values: { smoothing: options.smoothing ?? 0.5 },
		}),
		node("pt", "body_point", { settings: { point: options.point ?? "righthand_indextip" } }),
		node("split", "separate-vector"),
		node("col", "declare", {
			values: { x: 0, y: 0, z: options.blue ?? 0, w: 1 },
			types: { declare: "vec4f" },
		}),
	];
	const links: Link[] = [
		["cam", "texture", "bt", "texture"],
		["bt", "tracking", "pt", "tracking"],
		["pt", "position", "split", "v"],
		["split", "x", "col", "x"],
		["split", "y", "col", "y"],
		["pt", "depth", "col", "z"],
		["col", "value", "out", "color"],
	];
	if (options.drawn) {
		nodes.push(
			node("read", "sample-texture", {
				values: { extension: 0, interpolation: 1, level: 0 },
			}),
		);
		links.push(["cam", "texture", "read", "texture"]);
	}
	return project(nodes, links);
};

/**
 * The preview's centre pixel as a place in the picture (x, y up), in the page's code: the canvas
 * holds sRGB, and a Body Point's y goes up.
 */
export const CENTRE = `(() => {
	const canvas = document.querySelector(${JSON.stringify(PREVIEW)});
	const { data } = canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
	const linear = (byte) => {
		const c = byte / 255;
		return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
	};
	return [linear(data[0]) * ${String(WIDTH)}, (1 - linear(data[1])) * ${String(HEIGHT)}];
})()`;

/**
 * Where the index tip is in the preview: x is measured from the right with the mirror on, and
 * the right picture of the clip is `offset` further along.
 */
export const expectedPlace = (mirror: boolean, offset = 0) => {
	const x = offset + TIP.x;
	return { x: mirror ? WIDTH - x : x, y: TIP.y };
};

/**
 * Uploads a project into the editor, replacing the open one. `files` are the project's asset
 * files, by their paths in the project.
 */
export async function upload(
	editor: Bun.WebView,
	made: GraphProject,
	files: readonly [string, Uint8Array][] = [],
) {
	const bundle = packBundle({ kind: "project", json: JSON.stringify(made), files });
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

/** Counts of the page's workers made, still running, and the camera's live tracks. */
export type Counts = { made: number; alive: number; open: number };
export const counts = (editor: Bun.WebView) =>
	evaluateJson<Counts>(
		editor,
		`JSON.stringify({ made: window.__workersMade, alive: window.__workersAlive, open: window.__open() })`,
	);

/**
 * Installed in the page before the project: counts the workers made and the ones not terminated,
 * the camera streams and their live tracks, and gives the tracking worker the prefix in
 * `window.__prefix` (the script is fetched by the page, so the prefix goes in front of it).
 */
export const HOOKS = `window.__workersMade = 0;
window.__workersAlive = 0;
const RealWorker = window.Worker;
window.Worker = class extends RealWorker {
	constructor(...args) {
		super(...args);
		window.__workersMade += 1;
		window.__workersAlive += 1;
	}
	terminate() {
		if (!this.__ended) {
			this.__ended = true;
			window.__workersAlive -= 1;
		}
		super.terminate();
	}
};
window.__streams = [];
window.__open = () => window.__streams.flatMap((s) => s.getTracks()).filter((t) => t.readyState === "live").length;
const devices = navigator.mediaDevices;
const realGetUserMedia = devices.getUserMedia.bind(devices);
devices.getUserMedia = async (constraints) => {
	const stream = await realGetUserMedia(constraints);
	window.__streams.push(stream);
	return stream;
};
window.__prefix = "";
const realFetch = window.fetch.bind(window);
window.fetch = async (input, init) => {
	const response = await realFetch(input, init);
	const address = typeof input === "string" ? input : input.url;
	if (!address.endsWith("/tracking/worker.js") || !window.__prefix) return response;
	return new Response(window.__prefix + (await response.text()), { headers: { "content-type": "text/javascript" } });
};`;

/**
 * The video export of recording `recording` (or of the project, when it's undefined) from 0 for
 * `seconds` at 30 frames a second, decoded in the page: the centre pixel of each frame, as the
 * browser plays it. Frame k is the one shown at k / 30 seconds.
 */
export async function exportedCentres(
	editor: Bun.WebView,
	recording: string | undefined,
	seconds: number,
): Promise<number[][]> {
	const fps = 30;
	const source = recording === undefined ? "" : `recording: ${JSON.stringify(recording)}, `;
	await evaluateJson<string>(
		editor,
		`(async () => {
			const blob = await window.wgn.encodeVideo(window.wgn.preview, { format: "webm", quality: "high", ${source}start: 0, duration: ${String(seconds)}, fps: ${String(fps)} });
			window.__video = URL.createObjectURL(blob);
			return JSON.stringify(window.__video);
		})()`,
	);
	return evaluateJson<number[][]>(
		editor,
		`(async () => {
			const video = document.createElement("video");
			video.muted = true;
			video.src = window.__video;
			await new Promise((resolve, reject) => { video.onloadeddata = resolve; video.onerror = () => reject(new Error("the video can't be played")); });
			const canvas = document.createElement("canvas");
			canvas.width = video.videoWidth; canvas.height = video.videoHeight;
			const context = canvas.getContext("2d", { willReadFrequently: true });
			const out = [];
			for (let k = 0; k < ${String(Math.round(seconds * fps))}; k++) {
				// "seeked" can come just before the frame is shown, so the frame itself is waited for. The
				// limit is for a frame that was shown already.
				const shown = new Promise((resolve) => { video.requestVideoFrameCallback(resolve); });
				const seeked = new Promise((resolve) => { video.onseeked = resolve; });
				video.currentTime = (k + 0.5) / ${String(fps)};
				await seeked;
				await Promise.race([shown, new Promise((resolve) => { setTimeout(resolve, 500); })]);
				context.drawImage(video, 0, 0);
				out.push([...context.getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data].slice(0, 3));
			}
			return JSON.stringify(out);
		})()`,
	);
}

/** Saves the editor's screenshot to `folder/<name>.png`, when the run asks for them. */
export async function shot(editor: Bun.WebView, folder: string | undefined, name: string) {
	if (!folder) return;
	mkdirSync(folder, { recursive: true });
	const png = await editor.screenshot({ encoding: "base64" });
	writeFileSync(join(folder, `${name}.png`), Buffer.from(png, "base64"));
}

/** The project with no tracker in it, which a test uploads to stop the tracking. */
export const plainProject = async () =>
	JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu/smoke-uv/project.json")).text(),
	) as GraphProject;
