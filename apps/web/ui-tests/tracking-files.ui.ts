/**
 * Body tracking of a video file, analysed ahead: the points a Body Point reads from the file are
 * the ones of the frame the Video shows, whatever the order the preview and an export ask for them
 * in, and while the analysis runs. Nothing opens a camera.
 *
 * The clip is made in the page: an Image node (MediaPipe's pointing picture, letterboxed to 640 by
 * 480) slides to the right by a UV offset that follows Time, 2 s at 30 frames a second, and
 * `encodeVideo` writes it as a WebM. The WebM is added with the graph manager's `importFiles`, the
 * way a dropped file is. The tracked graph is a Video of that asset, a Body Tracking and a Body
 * Point painting the tip's place in the colour. A frame's tip is at `TIP` plus 160 pixels a
 * second of the clip.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { createHash } from "node:crypto";

import type { GraphProject } from "$core";
import {
	BlobSource,
	BufferTarget,
	EncodedPacketSink,
	EncodedVideoPacketSource,
	Input,
	Output,
	WEBM,
	WebMOutputFormat,
} from "mediabunny";

import {
	evaluateJson,
	openEditor,
	type Preview,
	settleFrames,
	startPreview,
	waitForPicture,
} from "./harness";
import {
	CENTRE,
	exportedCentres,
	fixturePicture,
	type GraphNode,
	HEIGHT,
	HOOKS,
	letterboxed,
	type Link,
	node,
	project,
	TIP,
	TOLERANCE_PX,
	upload,
	WIDTH,
} from "./tracking-page";

setDefaultTimeout(240_000);

/** The clip: seconds, frames a second, and how far the picture moves each second, in pixels. */
const CLIP_SECONDS = 2;
const FPS = 30;
const PX_PER_SECOND = 160;

/** The asset as the editor keeps it: what `importFiles` returns, as JSON. */
type AssetEntry = { id: string; name: string; file: string; kind: string } & Record<
	string,
	unknown
>;

/** A clip as the page made it: its asset, and the file's bytes. */
type Clip = { asset: AssetEntry; bytes: Uint8Array };

/** How a Video plays its file: the seconds of the project time it starts at, and its speed. */
type Playback = { start: number; speed: number; end: "loop" | "hold" | "transparent" };

let preview: Preview | undefined;
let editor: Bun.WebView;
let picture: { bytes: Uint8Array; name: string };
let clip: Clip;

/** The place of the tip in the preview's picture, at the clip's time `seconds`. */
const expectedAt = (seconds: number, perSecond = PX_PER_SECOND) => ({
	x: TIP.x + perSecond * seconds,
	y: TIP.y,
});

/** Whether a place is within the tolerance of the tip at `seconds`. */
const near = (place: number[], seconds: number, perSecond = PX_PER_SECOND) =>
	Math.abs((place[0] ?? NaN) - expectedAt(seconds, perSecond).x) <= TOLERANCE_PX &&
	Math.abs((place[1] ?? NaN) - expectedAt(seconds, perSecond).y) <= TOLERANCE_PX;

const centre = () => evaluateJson<number[]>(editor, `JSON.stringify(${CENTRE})`);

/** The preview's centre pixel's three channels, as drawn. */
const centrePixel = () =>
	evaluateJson<number[]>(
		editor,
		`JSON.stringify((() => {
			const canvas = document.querySelector('[aria-label="Preview"] canvas');
			const { data } = canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
			return [data[0], data[1], data[2]];
		})())`,
	);

/** The place a decoded frame's centre pixel is, in the picture's pixels, as CENTRE reads it. */
function placeOfPixel([r = 0, g = 0]: number[]): number[] {
	const linear = (byte: number) => {
		const c = byte / 255;
		return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
	};
	return [linear(r) * WIDTH, (1 - linear(g)) * HEIGHT];
}

/** The largest channel difference between two pixels, in steps of 255. */
const worstChannel = (a: number[], b: number[]) =>
	Math.max(...[0, 1, 2].map((i) => Math.abs((a[i] ?? 0) - (b[i] ?? 0))));

const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");

/** The same WebM with its packets copied as they are, and the picture turned by `degrees` (no encoding). */
async function turned(bytes: Uint8Array, degrees: 90 | 180 | 270): Promise<Uint8Array> {
	const input = new Input({
		formats: [WEBM],
		source: new BlobSource(new Blob([new Uint8Array(bytes)])),
	});
	try {
		const track = await input.getPrimaryVideoTrack();
		const codec = await track?.getCodec();
		const config = await track?.getDecoderConfig();
		if (!track || !codec || !config) throw new Error("the clip has no video track to turn");
		const target = new BufferTarget();
		const output = new Output({ format: new WebMOutputFormat(), target });
		const source = new EncodedVideoPacketSource(codec);
		output.addVideoTrack(source, { rotation: degrees });
		await output.start();
		let first = true;
		for await (const packet of new EncodedPacketSink(track).packets()) {
			await source.add(packet, first ? { decoderConfig: config } : undefined);
			first = false;
		}
		source.close();
		await output.finalize();
		if (!target.buffer) throw new Error("the turned clip wasn't written");
		return new Uint8Array(target.buffer);
	} finally {
		input.dispose();
	}
}

/** A WebM's bytes as a Blob expression for `addedClip`. */
const blobOf = (bytes: Uint8Array) =>
	`(async () => new Blob([Uint8Array.from(atob(${JSON.stringify(Buffer.from(bytes).toString("base64"))}), (c) => c.charCodeAt(0))], { type: "video/webm" }))()`;

/** The preview's centre pixel as the fractions a Body Point's position is (x, and y up), from its colour. */
const FRACTIONS_OF_CENTRE = `(() => {
	const canvas = document.querySelector('[aria-label="Preview"] canvas');
	const { data } = canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
	const linear = (byte) => { const c = byte / 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
	return [linear(data[0]), linear(data[1])];
})()`;
const fractionsOfCentre = () =>
	evaluateJson<number[]>(editor, `JSON.stringify(${FRACTIONS_OF_CENTRE})`);

/** The preview's picture as 8 by 8 cells of means, row by row, each [r, g, b] in bytes. */
const gridOfPreview = () =>
	evaluateJson<number[][]>(
		editor,
		`JSON.stringify((() => {
			const canvas = document.querySelector('[aria-label="Preview"] canvas');
			const { data, width, height } = canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height);
			const cells = [];
			for (let row = 0; row < 8; row++) {
				for (let col = 0; col < 8; col++) {
					const sum = [0, 0, 0];
					let n = 0;
					for (let y = Math.floor((row * height) / 8); y < Math.floor(((row + 1) * height) / 8); y++) {
						for (let x = Math.floor((col * width) / 8); x < Math.floor(((col + 1) * width) / 8); x++) {
							const k = (y * width + x) * 4;
							sum[0] += data[k]; sum[1] += data[k + 1]; sum[2] += data[k + 2];
							n++;
						}
					}
					cells.push(sum.map((s) => s / n));
				}
			}
			return cells;
		})())`,
	);

/** The project of the clip: the picture, moved by `time` times `rate` of the width per second. */
async function slideProject(asset: AssetEntry, rate = 0.25): Promise<GraphProject> {
	const made = await project(
		[
			node("out", "frag-output"),
			node("pic", "image", { asset: asset.id }),
			node("time", "time"),
			node("uv", "uv"),
			node("rate", "declare", {
				values: { x: rate, y: 0, z: 0, w: 0 },
				types: { declare: "vec2f" },
			}),
			node("speed", "mul"),
			node("shift", "sub"),
			node("read", "sample-texture", {
				values: { extension: 0, interpolation: 1, level: 0 },
			}),
		],
		[
			["time", "seconds", "speed", "operands"],
			["rate", "value", "speed", "operands"],
			["uv", "uv", "shift", "a"],
			["speed", "result", "shift", "b"],
			["pic", "texture", "read", "texture"],
			["shift", "result", "read", "uv"],
			["read", "color", "out", "color"],
		],
	);
	made.assets = [asset as unknown as NonNullable<GraphProject["assets"]>[number]];
	return made;
}

/**
 * The tracked graph of a texture: a Body Tracking of `sourceNodes`' texture (linked by
 * `sourceLinks`, which reach the Body Tracking's `texture`), and a Body Point's colour.
 */
function trackedGraph(
	sourceNodes: GraphNode[],
	sourceLinks: Link[],
	options: { quality?: string } = {},
): Promise<GraphProject> {
	return project(
		[
			node("out", "frag-output"),
			...sourceNodes,
			node("bt", "body_tracking", {
				settings: {
					hands: "on",
					body: "off",
					face: "off",
					quality: options.quality ?? "lite",
				},
				values: { smoothing: 0 },
			}),
			node("pt", "body_point", { settings: { point: "righthand_indextip" } }),
			node("split", "separate-vector"),
			node("col", "declare", {
				values: { x: 0, y: 0, z: 0, w: 1 },
				types: { declare: "vec4f" },
			}),
		],
		[
			...sourceLinks,
			["bt", "tracking", "pt", "tracking"],
			["pt", "position", "split", "v"],
			["split", "x", "col", "x"],
			["split", "y", "col", "y"],
			["pt", "depth", "col", "z"],
			["col", "value", "out", "color"],
		] satisfies Link[],
	);
}

/**
 * The tracked graph of a Video of `asset`. `linkedTime` links the Video's time to Time x 0.5, so
 * the Video shows the project's time halved.
 */
async function trackedVideo(
	asset: AssetEntry,
	options: { quality?: string; playback?: Playback; linkedTime?: boolean } = {},
): Promise<GraphProject> {
	const nodes: GraphNode[] = [
		node("vid", "video", {
			asset: asset.id,
			playback: options.playback ?? { start: 0, speed: 1, end: "hold" },
		}),
	];
	const links: Link[] = [["vid", "texture", "bt", "texture"]];
	if (options.linkedTime) {
		nodes.push(
			node("time", "time"),
			node("half", "declare", {
				values: { x: 0.5, y: 0, z: 0, w: 0 },
				types: { declare: "f32" },
			}),
			node("scale", "mul"),
		);
		links.push(
			["time", "seconds", "scale", "operands"],
			["half", "value", "scale", "operands"],
			["scale", "result", "vid", "time"],
		);
	}
	const made = await trackedGraph(nodes, links, options);
	made.assets = [asset as unknown as NonNullable<GraphProject["assets"]>[number]];
	return made;
}

/** A Video of `asset` shown over the whole preview, so its picture is what the preview shows. */
async function shownVideo(asset: AssetEntry): Promise<GraphProject> {
	const made = await project(
		[
			node("out", "frag-output"),
			node("vid", "video", {
				asset: asset.id,
				playback: { start: 0, speed: 1, end: "hold" },
			}),
			node("uv", "uv"),
			node("read", "sample-texture", {
				values: { extension: 0, interpolation: 1, level: 0 },
			}),
		],
		[
			["uv", "uv", "read", "uv"],
			["vid", "texture", "read", "texture"],
			["read", "color", "out", "color"],
		],
	);
	made.assets = [asset as unknown as NonNullable<GraphProject["assets"]>[number]];
	return made;
}

/** The preview's grid once two readings in a row agree: the picture is drawn, not one still decoding. */
async function settledGrid(): Promise<number[][]> {
	let last = await gridOfPreview();
	for (let attempt = 0; attempt < 50; attempt++) {
		await new Promise((resolve) => setTimeout(resolve, 100));
		const next = await gridOfPreview();
		if (JSON.stringify(next) === JSON.stringify(last)) return next;
		last = next;
	}
	throw new Error("the preview's picture didn't settle");
}

/** The picture's asset entry, with its file's bytes, as a project carries it. */
function pictureAsset(): AssetEntry {
	return {
		kind: "image",
		id: "pointing",
		name: "pointing",
		file: "assets/images/pointing.jpg",
		mime: "image/jpeg",
		bytes: picture.bytes.length,
		hash: sha256(picture.bytes),
		width: WIDTH,
		height: HEIGHT,
	};
}

/** Adds the WebM `blobCode` gives the page as an asset, the way a dropped file is, and returns it. */
async function addedClip(blobCode: string): Promise<Clip> {
	const added = await editor.evaluate(`(async () => {
		const blob = await ${blobCode};
		const [added] = await window.wgn.graph.importFiles([new File([blob], "slide.webm", { type: "video/webm" })]);
		const bytes = new Uint8Array(await window.wgn.graph.assetFiles.get(added.id).arrayBuffer());
		let text = "";
		for (const byte of bytes) text += String.fromCharCode(byte);
		return JSON.stringify({ asset: added, bytes: btoa(text) });
	})()`);
	if (typeof added !== "string") throw new Error("the clip wasn't made");
	const parsed = JSON.parse(added) as { asset: AssetEntry; bytes: string };
	const bytes = Uint8Array.from(Buffer.from(parsed.bytes, "base64"));
	if (bytes.length === 0) throw new Error("the clip is empty");
	return { asset: parsed.asset, bytes };
}

/**
 * A clip of the slide moved at `rate`, encoded at `quality`. The slide project is the open one
 * while it's encoded, so the open project is replaced: each rate's Declare keeps the same id, and
 * takes the rate it is uploaded with.
 */
async function slideClip(rate: number, quality: string): Promise<Clip> {
	const asset = pictureAsset();
	await upload(editor, await slideProject(asset, rate), [[asset.file, picture.bytes]]);
	return addedClip(
		`window.wgn.encodeVideo(window.wgn.preview, { format: "webm", quality: ${JSON.stringify(quality)}, start: 0, duration: ${String(CLIP_SECONDS)}, fps: ${String(FPS)} })`,
	);
}

/** Waits until the preview's centre is at `place`, and returns it. */
async function tipWhere(place: { x: number; y: number }, what: string): Promise<number[]> {
	await waitForPicture(
		editor,
		`(() => { const [x, y] = ${CENTRE}; return Math.abs(x - ${String(place.x)}) <= ${String(TOLERANCE_PX)} && Math.abs(y - ${String(place.y)}) <= ${String(TOLERANCE_PX)}; })()`,
		what,
		60_000,
	);
	return centre();
}

/** Waits until the preview's centre is the tip of the clip at `seconds`, and returns its place. */
const tipAt = (seconds: number, what: string, perSecond = PX_PER_SECOND) =>
	tipWhere(expectedAt(seconds, perSecond), what);

/** Uploads the tracked graph of a clip, with the clip's file. */
async function uploadTracked(file: Clip, options: Parameters<typeof trackedVideo>[1] = {}) {
	await upload(editor, await trackedVideo(file.asset, options), [[file.asset.file, file.bytes]]);
}

/** Whether a place is the tip of the still picture, within the tolerance. */
const nearTip = (place: number[]) =>
	Math.abs((place[0] ?? NaN) - TIP.x) <= TOLERANCE_PX &&
	Math.abs((place[1] ?? NaN) - TIP.y) <= TOLERANCE_PX;

beforeAll(async () => {
	preview = await startPreview();
	const made = await letterboxed(
		await fixturePicture("mediapipe-pointing-up.jpg"),
		preview.origin,
	);
	picture = { bytes: Buffer.from(made.left, "base64"), name: "pointing.jpg" };
	editor = await openEditor(preview.origin, { renderer: "webgl2" }, "/editor?test-handles");
	await editor.evaluate(`(() => { ${HOOKS} })()`);
	clip = await slideClip(0.25, "high");
});

afterAll(async () => {
	editor.close();
	await preview?.stop();
});

describe("body tracking of a video file", () => {
	test("playing the whole clip while its analysis runs: the tracking doesn't stop", async () => {
		await uploadTracked(clip);
		await editor.evaluate(`(() => {
			window.__notices = [];
			setInterval(() => {
				const notice = window.wgn.preview.trackingNotice;
				if (notice) window.__notices.push(notice.title + " | " + notice.message);
			}, 20);
			window.wgn.preview.seek(0);
			window.wgn.preview.play();
		})()`);
		await waitForPicture(
			editor,
			`window.wgn.preview.time >= ${String(CLIP_SECONDS - 0.1)} || !window.wgn.preview.playing`,
			"the playback to reach the end of the clip",
			60_000,
		);
		await editor.evaluate(`window.wgn.preview.pause()`);
		// The analysis is finished, and none of it stopped: a failure would have rejected it.
		await editor.evaluate(`window.wgn.preview.filesReady()`);
		const notices = await evaluateJson<string[]>(editor, `JSON.stringify(window.__notices)`);
		expect(
			notices.filter((notice) => notice.includes("stopped")),
			`notices while playing: ${JSON.stringify(notices)}`,
		).toEqual([]);
		expect(
			notices.some((notice) => notice.startsWith(`Tracking ${clip.asset.name} | `)),
			`the notice names the file: ${JSON.stringify(notices)}`,
		).toBe(true);
	});

	test("paused at mixed times, the tip is where the clip puts it, the same each time", async () => {
		const times = [1.5, 0.3, 1.5, 0.9, 1.8, 0.3, 1.2, 0.6];
		const places: { seconds: number; place: number[] }[] = [];
		for (const seconds of times) {
			await editor.evaluate(`window.wgn.preview.seek(${String(seconds)})`);
			const place = await tipAt(seconds, `the tip at ${String(seconds)} s`);
			places.push({ seconds, place });
			expect(near(place, seconds), `at ${String(seconds)} s: ${JSON.stringify(place)}`).toBe(
				true,
			);
		}
		// Asked for 1.5 s twice, the same place: the read doesn't depend on the order.
		expect(places[0]?.place).toEqual(places[2]?.place);
	});

	test("the notice says the file's name and how far its analysis is, then goes", async () => {
		// The notice of the analysis is in the page's list from the first test; the analysis is kept.
		const notices = await evaluateJson<string[]>(editor, `JSON.stringify(window.__notices)`);
		const progress = notices
			.filter((notice) => notice.startsWith(`Tracking ${clip.asset.name} | `))
			.map((notice) => notice.split(" | ")[1] ?? "");
		expect(progress.length, "the notices of the analysis").toBeGreaterThan(0);
		expect(progress.every((message) => /^\d+%$/.test(message))).toBe(true);
		const shown = await evaluateJson<boolean>(
			editor,
			`JSON.stringify(window.wgn.preview.trackingNotice === null)`,
		);
		expect(shown, "the notice is gone once the analysis is done").toBe(true);
	});

	test("no camera is opened for a tracking of a file", async () => {
		const streams = await evaluateJson<number>(
			editor,
			`JSON.stringify(window.__streams.length)`,
		);
		expect(streams).toBe(0);
	});

	test("an export started while its analysis runs has the tip in each frame, as the preview shows it", async () => {
		// Another quality is another file: one not analysed yet.
		const fresh = await slideClip(0.25, "medium");
		await uploadTracked(fresh);
		const before = await evaluateJson<number>(
			editor,
			`JSON.stringify(window.__notices.length)`,
		);
		// The export asks for the analysis first: it runs while the export starts.
		const exported = await exportedCentres(editor, undefined, 1);
		const during = await evaluateJson<string[]>(
			editor,
			`JSON.stringify(window.__notices.slice(${String(before)}))`,
		);
		expect(
			during.some((notice) => notice.startsWith(`Tracking ${fresh.asset.name} | `)),
			`the analysis ran during the export: ${JSON.stringify(during)}`,
		).toBe(true);
		expect(exported.length).toBe(FPS);
		// Frame k is the one shown at k / 30 seconds: its centre is the tip at that time.
		const off = exported.flatMap((pixel, k) => (near(placeOfPixel(pixel), k / FPS) ? [] : [k]));
		expect(off, `frames whose tip is elsewhere: ${JSON.stringify(off)}`).toEqual([]);
		// The preview paused at the same times shows the same pixels, to 12 steps of 255.
		await editor.evaluate(`window.wgn.preview.pause()`);
		for (let k = 0; k < exported.length; k += 3) {
			await editor.evaluate(`window.wgn.preview.seek(${String(k / FPS)})`);
			await tipAt(k / FPS, `the tip at frame ${String(k)}`);
			const shown = await centrePixel();
			const worst = worstChannel(shown, exported[k] ?? []);
			expect(
				worst,
				`frame ${String(k)}: preview ${JSON.stringify(shown)}, export ${JSON.stringify(exported[k])}`,
			).toBeLessThanOrEqual(12);
		}
	});

	test("while an export runs, the preview shows the tip of its own time", async () => {
		await uploadTracked(clip);
		await editor.evaluate(`window.wgn.preview.pause()`);
		await editor.evaluate(`(() => {
			window.__exportDone = false;
			window.__export = window.wgn.encodeVideo(window.wgn.preview, { format: "webm", quality: "high", start: 0, duration: ${String(CLIP_SECONDS)}, fps: ${String(FPS)} }).then((blob) => { window.__exportDone = true; return blob.size; });
		})()`);
		const checks: { seconds: number; exporting: boolean; near: boolean }[] = [];
		for (const seconds of [1.6, 0.2, 1.1, 0.7, 1.9, 0.4]) {
			await editor.evaluate(`window.wgn.preview.seek(${String(seconds)})`);
			const place = await tipAt(
				seconds,
				`the tip at ${String(seconds)} s, during the export`,
			);
			const exporting = await evaluateJson<boolean>(
				editor,
				`JSON.stringify(!window.__exportDone)`,
			);
			checks.push({ seconds, exporting, near: near(place, seconds) });
		}
		expect(
			checks.every((check) => check.near),
			JSON.stringify(checks),
		).toBe(true);
		expect(
			checks.some((check) => check.exporting),
			`checks made while the export ran: ${JSON.stringify(checks)}`,
		).toBe(true);
		const size = await evaluateJson<number>(editor, `JSON.stringify(await window.__export)`);
		expect(size).toBeGreaterThan(0);
	});

	test("speed 2 from 0.5 s, edited on the Video: the place is the video's second shown, and no tracker is made", async () => {
		const fresh = await slideClip(0.25, "very-high");
		await uploadTracked(fresh);
		await editor.evaluate(`window.wgn.preview.filesReady()`);
		await editor.evaluate(`window.wgn.preview.pause()`);
		// The speed and start change as an edit of the Video: the file is the same Blob, so no
		// tracker is made for it, and no notice shows.
		const workers = await evaluateJson<number>(editor, `JSON.stringify(window.__workersMade)`);
		await editor.evaluate(
			`window.wgn.graph.apply({ kind: "updateNodeData", args: { nodeId: "vid", patch: { playback: { start: 0.5, speed: 2, end: "hold" } } } })`,
		);
		const ready = await evaluateJson<{ notice: boolean; made: number }>(
			editor,
			`(async () => {
				await window.wgn.preview.filesReady();
				return JSON.stringify({ notice: window.wgn.preview.trackingNotice !== null, made: window.__workersMade });
			})()`,
		);
		expect(ready.notice, "no notice for the changed speed").toBe(false);
		expect(ready.made - workers, "trackers made for the changed speed").toBe(0);
		// The Video's second is (time - 0.5) x 2, held at the clip's end.
		for (const seconds of [0.75, 0.9, 1.1, 1.3]) {
			await editor.evaluate(`window.wgn.preview.seek(${String(seconds)})`);
			const video = (seconds - 0.5) * 2;
			const place = await tipAt(
				video,
				`the tip of second ${String(video)}, at ${String(seconds)} s`,
			);
			expect(near(place, video), `at ${String(seconds)} s: ${JSON.stringify(place)}`).toBe(
				true,
			);
		}
		// The same speed with the Video's time linked to Time x 0.5 through a mul: the Video's
		// second is then (0.5 t - 0.5) x 2 = t - 1, so the tip follows the linked time.
		await uploadTracked(fresh, {
			playback: { start: 0.5, speed: 2, end: "hold" },
			linkedTime: true,
		});
		await editor.evaluate(`window.wgn.preview.pause()`);
		for (const seconds of [1.25, 1.75, 2.25, 2.75]) {
			await editor.evaluate(`window.wgn.preview.seek(${String(seconds)})`);
			const video = seconds - 1;
			const place = await tipAt(
				video,
				`the tip of second ${String(video)} through the linked time, at ${String(seconds)} s`,
			);
			expect(
				near(place, video),
				`linked, at ${String(seconds)} s: ${JSON.stringify(place)}`,
			).toBe(true);
		}
	});

	test("an Image node in place of the Video: the tip at once and at any time, from one analysis", async () => {
		const asset = pictureAsset();
		await editor.evaluate(`window.wgn.preview.pause()`);
		const made = await trackedGraph(
			[node("pic", "image", { asset: asset.id })],
			[["pic", "texture", "bt", "texture"]],
		);
		made.assets = [asset as unknown as NonNullable<GraphProject["assets"]>[number]];
		await upload(editor, made, [[asset.file, picture.bytes]]);
		const first = await tipWhere(TIP, "the tip of the image, at once");
		expect(nearTip(first), `the image's tip: ${JSON.stringify(first)}`).toBe(true);
		const workersAtOnce = await evaluateJson<number>(
			editor,
			`JSON.stringify(window.__workersMade)`,
		);
		for (const seconds of [0.7, 1.9, 0.3]) {
			await editor.evaluate(`window.wgn.preview.seek(${String(seconds)})`);
			const place = await tipWhere(TIP, `the tip of the image at ${String(seconds)} s`);
			expect(nearTip(place), `at ${String(seconds)} s: ${JSON.stringify(place)}`).toBe(true);
		}
		const workersAfter = await evaluateJson<number>(
			editor,
			`JSON.stringify(window.__workersMade)`,
		);
		expect(workersAfter, "no new analysis while the time changes").toBe(workersAtOnce);
	});

	test("a replaced file gives the new file's points", async () => {
		const other = await slideClip(0.125, "high");
		await uploadTracked(clip);
		await editor.evaluate(`window.wgn.preview.pause()`);
		await editor.evaluate(`window.wgn.preview.seek(1.5)`);
		await tipAt(1.5, "the tip of the original clip");
		const replaced = await evaluateJson<boolean>(
			editor,
			`(async () => {
				const bytes = Uint8Array.from(atob(${JSON.stringify(Buffer.from(other.bytes).toString("base64"))}), (c) => c.charCodeAt(0));
				const file = new File([bytes], "slide.webm", { type: "video/webm" });
				return JSON.stringify(await window.wgn.graph.replaceAssetFile(${JSON.stringify(clip.asset.id)}, file));
			})()`,
		);
		expect(replaced, "the asset took the new file").toBe(true);
		const place = await tipAt(1.5, "the tip of the replaced file", 80);
		expect(near(place, 1.5, 80), JSON.stringify(place)).toBe(true);
		expect(near(place, 1.5), "the original's place is gone").toBe(false);
	});

	test("a clip turned by 90 degrees: the Body Point is where the turned picture shows the tip", async () => {
		const turnedFile = await addedClip(blobOf(await turned(clip.bytes, 90)));
		await uploadTracked(turnedFile);
		await editor.evaluate(`window.wgn.preview.pause()`);
		// Stored (x, y), y down, in the 640 by 480 picture, is shown turned clockwise at (480 - y, x) of
		// 480 by 640. The Body Point's position is (u, v) with y up: (1 - y / 480, 1 - x / 640).
		for (const seconds of [0.4, 1.2, 1.8]) {
			const x = TIP.x + PX_PER_SECOND * seconds;
			const wantU = 1 - TIP.y / HEIGHT;
			const wantV = 1 - x / WIDTH;
			await editor.evaluate(`window.wgn.preview.seek(${String(seconds)})`);
			await waitForPicture(
				editor,
				`(() => { const [u, v] = ${FRACTIONS_OF_CENTRE}; return Math.abs(u - ${String(wantU)}) <= ${String(12 / 480)} && Math.abs(v - ${String(wantV)}) <= ${String(12 / 640)}; })()`,
				`the turned tip at ${String(seconds)} s`,
				60_000,
			);
			const [u = NaN, v = NaN] = await fractionsOfCentre();
			expect(
				Math.abs(u - wantU),
				`u at ${String(seconds)} s: ${String(u)}`,
			).toBeLessThanOrEqual(12 / 480);
			expect(
				Math.abs(v - wantV),
				`v at ${String(seconds)} s: ${String(v)}`,
			).toBeLessThanOrEqual(12 / 640);
		}
	});

	test("a clip turned by 90 degrees is shown upright: its picture is the unturned one, turned", async () => {
		const turnedFile = await addedClip(blobOf(await turned(clip.bytes, 90)));
		await editor.evaluate(`window.wgn.preview.pause()`);
		await upload(editor, await shownVideo(clip.asset), [[clip.asset.file, clip.bytes]]);
		await editor.evaluate(`window.wgn.preview.seek(1.2)`);
		await settleFrames(editor);
		const flat = await settledGrid();
		await upload(editor, await shownVideo(turnedFile.asset), [
			[turnedFile.asset.file, turnedFile.bytes],
		]);
		await editor.evaluate(`window.wgn.preview.seek(1.2)`);
		await settleFrames(editor);
		const upright = await settledGrid();
		// The shown cell (row j, column i) is the stored cell (row 7 - i, column j). A cell over a sharp edge of the
		// picture can differ by about 10 steps (a sub-pixel shift of the sampling): the mean is 3.
		const differences: number[] = [];
		for (let j = 0; j < 8; j++) {
			for (let i = 0; i < 8; i++) {
				differences.push(
					worstChannel(upright[j * 8 + i] ?? [], flat[(7 - i) * 8 + j] ?? []),
				);
			}
		}
		expect(
			Math.max(...differences),
			`cell differences: ${JSON.stringify(differences)}`,
		).toBeLessThanOrEqual(12);
	});
});
