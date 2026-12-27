// Writes the GPU fixtures under fixtures/gpu from graphs built with the runtime test harness.
// Run from packages/runtime: bun --conditions=webgpu-nodes-source scripts/gpu-fixtures.ts [name prefix…]

import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { deflateSync } from "node:zlib";

import {
	type Asset,
	buildGroupText,
	DEFAULT_PLAYBACK,
	type GraphModel,
	type GraphProject,
	VIDEO_INTERVAL,
} from "$core";
import type { GpuFixture, Motion } from "$core/testing";
import type { Size } from "$player";

import { parseGpuFixture } from "../src/gpu-tests/fixtures";
import { graph, socket, type TestLink, type TestNode } from "../src/gpu-tests/harness";

const FIXTURES = join(import.meta.dir, "../../../fixtures/gpu");
/** Each picture is stored once, by its hash, for every fixture that uses it. */
const PICTURES = join(import.meta.dir, "../../../fixtures/assets/images");
/** The recorded pictures of image checks: raw f32 RGBA, each stored once by its hash. */
const RECORDED_PICTURES = join(import.meta.dir, "../../../fixtures/assets/pictures");
/** Homebrew's `ffmpeg-full` on macOS (its `ffmpeg` has no libvpx), otherwise the one on the PATH. */
const HOMEBREW_FFMPEG = "/opt/homebrew/opt/ffmpeg-full/bin/ffmpeg";
const FFMPEG = existsSync(HOMEBREW_FFMPEG) ? HOMEBREW_FFMPEG : "ffmpeg";

type StoredCheck = GpuFixture["checks"][number];
type ImageCheck = Extract<StoredCheck, { kind: "image" }>;
/** A check as a fixture is built: an image check names its picture by `file`, which `write` stores by hash. */
type BuiltCheck =
	Exclude<StoredCheck, { kind: "image" }> | (Omit<ImageCheck, "hash"> & { file: string });
type ExpectFile = Partial<Omit<GpuFixture, "checks">> &
	Pick<GpuFixture, "description" | "size"> & { checks: BuiltCheck[] };
type Pixel = Extract<GpuFixture["checks"][number], { kind: "pixels" }>["pixels"][number];
type Fixture = {
	name: string;
	model: GraphModel;
	expect: ExpectFile;
	files?: Map<string, Uint8Array>;
};

/** The format the TypeScript tests drew to, which the fixtures keep for the same precision. */
const FORMAT = "rgba16float";

const number = (id: string, x: number): TestNode => ({
	id,
	type: "declare",
	data: { values: { x } },
});

function renderItem(format: "rgba16float" | "rgba8unorm" | "rgba32float") {
	return { items: [{ id: "item", label: "Item", type: "vec4f" as const, format }] };
}

function pixel(x: number, y: number, r: number | null, g: number | null = null): Pixel {
	return { x, y, rgba: [r, g, null, null] };
}

// Loops

/** A loop halving its item each iteration, from the UV's x, given back as the frame. */
function halving(iterations: number, kind: "value" | "texture"): GraphModel {
	const item = { id: "item", label: "Item", type: kind === "value" ? "f32" : "texture" } as const;
	const feed: [TestNode[], TestLink[]] =
		kind === "value"
			? [[], [["x", "x", "start", "item"]]]
			: [
					[{ id: "drawn", type: "render-texture", data: renderItem("rgba16float") }],
					[
						["x", "x", "drawn", "item"],
						["drawn", "item", "start", "item"],
					],
				];
	return graph(
		[
			{
				id: "start",
				type: "pass-repeat-input",
				data: { pairedOutput: "end", values: { iterations } },
			},
			{
				id: "end",
				type: "pass-repeat-output",
				data: { items: [{ ...item, size: "scale" }] },
			},
			{ id: "uv", type: "uv" },
			{ id: "x", type: "separate-vector" },
			number("one", 1),
			number("half", 0.5),
			{ id: "next", type: "add" },
			{ id: "scale", type: "pow" },
			...feed[0],
		],
		[
			["uv", "uv", "x", "v"],
			["start", "item", "end", "item"],
			["end", "item", "out", "color"],
			["start", "iteration", "next", "operands"],
			["one", "value", "next", "operands"],
			["half", "value", "scale", "e1"],
			["next", "result", "scale", "e2"],
			["scale", "result", "end", "scale:item"],
			...feed[1],
		],
	);
}

function loopFixtures(): Fixture[] {
	const fixtures: Fixture[] = [];
	for (const kind of ["value", "texture"] as const) {
		for (const iterations of [0, 1, 2, 3]) {
			fixtures.push({
				name: `loop-${kind}-${String(iterations)}`,
				model: halving(iterations, kind),
				expect: {
					description: `A loop's ${kind} item after ${String(iterations)} iterations, which halve it, keeps its content when its size changes every iteration: the right edge is 1. The nearest texel of a texture an eighth of the size is up to 4 pixels away.`,
					size: { width: 64, height: 64 },
					format: FORMAT,
					checks: [
						{
							kind: "pixels",
							tolerance: { abs: 0.08, rel: 0 },
							pixels: [pixel(63, 32, 1)],
						},
					],
				},
			});
		}
	}
	return fixtures;
}

// Mip levels

function mipFixture(height: number, level: number): Fixture {
	const model = graph(
		[
			{ id: "uv", type: "uv" },
			{
				id: "drawn",
				type: "render-texture",
				data: {
					...renderItem("rgba16float"),
					settings: { mode: "scale", mips: "on" },
				},
			},
			{ id: "read", type: "sample-texture", data: { values: { level } } },
		],
		[
			["uv", "uv", "drawn", "item"],
			["drawn", "item", "read", "texture"],
			["read", "color", "out", "color"],
		],
	);
	const y = Math.round(height * 0.9);
	return {
		name: `mip-${String(height)}-level-${String(level)}`,
		model,
		expect: {
			description: `A ${String(height)} px tall texture sampled at mip level ${String(level)} stays in place: its green at 90 % of the height is the UV there, within 1.5 px. A half float's step at this value is about a pixel.`,
			size: { width: 64, height },
			format: FORMAT,
			checks: [
				{
					kind: "pixels",
					tolerance: { abs: 1.5 / height, rel: 0 },
					pixels: [pixel(32, y, null, 1 - (y + 0.5) / height)],
				},
			],
		},
	};
}

function mipFixtures(): Fixture[] {
	const fixtures: Fixture[] = [];
	for (const height of [1080, 1023, 768]) {
		for (const level of [3, 5, 6]) fixtures.push(mipFixture(height, level));
	}
	return fixtures;
}

// Formats

/**
 * A texture's format is part of its plan's key (see `planKey` in core), so
 * each format is drawn here and the loaded texel checked against the CPU.
 */
function formatFixture(format: "rgba16float" | "rgba8unorm" | "rgba32float"): Fixture {
	return {
		name: `format-${format}`,
		model: graph(
			[
				{ id: "uv", type: "uv" },
				{ id: "drawn", type: "render-texture", data: renderItem(format) },
				{ id: "read", type: "load-texel" },
			],
			[
				["uv", "uv", "drawn", "item"],
				["drawn", "item", "read", "texture"],
				["read", "value", "out", "color"],
			],
		),
		expect: {
			description: `A ${format} render texture read back by Load Texel: its top-left 4 by 4 texels match the CPU, within one 8-bit step.`,
			size: { width: 16, height: 16 },
			format: FORMAT,
			checks: [
				{
					kind: "cpu",
					region: { x: 0, y: 0, width: 4, height: 4 },
					stride: 1,
					maxOff: 0,
					tolerance: { abs: 1 / 255, rel: 0 },
				},
			],
		},
	};
}

// Size and group loop

function sizeFixture(): Fixture {
	const model = graph(
		[
			{ id: "time", type: "time" },
			{ id: "uv", type: "uv" },
			number("one", 1),
			{ id: "a", type: "render-texture", data: renderItem("rgba16float") },
			{
				id: "b",
				type: "render-texture",
				data: { ...renderItem("rgba16float"), values: { scale: 0.5 } },
			},
			{ id: "size", type: "texture-size" },
			{ id: "x", type: "separate-vector" },
			{ id: "scaled", type: "mul" },
		],
		[
			["time", "seconds", "a", "scale"],
			["uv", "uv", "a", "item"],
			["a", "item", "b", "item"],
			["b", "item", "size", "texture"],
			["size", "size", "x", "v"],
			["x", "x", "scaled", "operands"],
			["one", "value", "scaled", "operands"],
			["scaled", "result", "out", "color"],
		],
	);
	return {
		name: "texture-size-of-another",
		model,
		expect: {
			description:
				"A texture sized by another is right while its own size is read: a half-scale texture of a 64 px canvas is 8 px wide at this frame.",
			size: { width: 64, height: 64 },
			format: FORMAT,
			frames: [{ time: 0.25, delta: 1 / 60, frame: 15 }],
			checks: [{ kind: "pixels", tolerance: { abs: 0, rel: 0 }, pixels: [pixel(0, 0, 8)] }],
		},
	};
}

function groupLoopFixture(): Fixture {
	const remap = (label: string) => socket("std-remap", "inputs", label);
	const model = graph(
		[
			{ id: "time", type: "time" },
			{
				id: "start",
				type: "repeat-input",
				data: { pairedOutput: "end", values: { iterations: 3 } },
			},
			{
				id: "end",
				type: "repeat-output",
				data: { items: [{ id: "item", label: "Item", type: "f32" }] },
			},
			{
				id: "double",
				type: "node-group",
				group: "std-remap",
				data: {
					values: {
						[remap("From Min")]: 0,
						[remap("From Max")]: 1,
						[remap("To Min")]: 0,
						[remap("To Max")]: 2,
					},
				},
			},
		],
		[
			["time", "seconds", "start", "item"],
			["start", "item", "double", remap("Value")],
			["double", socket("std-remap", "outputs", "Result"), "end", "item"],
			["end", "item", "out", "color"],
		],
	);
	return {
		name: "group-in-repeat-zone",
		model,
		expect: {
			description:
				"A group in a repeat zone over frame values runs in every iteration: time 3 doubled three times is 24.",
			size: { width: 4, height: 4 },
			format: FORMAT,
			frames: [{ time: 3, delta: 1 / 60, frame: 180 }],
			checks: [{ kind: "pixels", tolerance: { abs: 0, rel: 0 }, pixels: [pixel(0, 0, 24)] }],
		},
	};
}

// Video

function srgbToLinear(encoded: number): number {
	return encoded <= 0.04045 ? encoded / 12.92 : ((encoded + 0.055) / 1.055) ** 2.4;
}

function linearToSrgb(linear: number): number {
	return linear <= 0.0031308 ? linear * 12.92 : 1.055 * linear ** (1 / 2.4) - 0.055;
}

/** WebM of `frames` frames of 64 by 64 greys, frame i being `round(255 * i / frames)`. */
async function encodeGreys(frames: number, fps: number): Promise<Uint8Array> {
	const process = Bun.spawn(
		[
			FFMPEG,
			"-v",
			"error",
			"-f",
			"rawvideo",
			"-pix_fmt",
			"gray",
			"-s",
			"64x64",
			"-r",
			String(fps),
			"-i",
			"pipe:0",
			"-c:v",
			"libvpx-vp9",
			"-lossless",
			"1",
			"-r",
			String(fps),
			"-f",
			"webm",
			"pipe:1",
		],
		{ stdin: "pipe", stdout: "pipe", stderr: "pipe" },
	);
	// Read while writing: the encoder's output would fill its pipe and stall the input.
	const output = new Response(process.stdout).arrayBuffer();
	const log = new Response(process.stderr).text();
	for (let i = 0; i < frames; i++) {
		void process.stdin.write(new Uint8Array(64 * 64).fill(Math.round((255 * i) / frames)));
	}
	await process.stdin.end();
	const [data, errors, code] = [await output, await log, await process.exited];
	if (code !== 0) throw new Error(`ffmpeg failed: ${errors}`);
	return new Uint8Array(data);
}

/** The greys video: 24 frames at 30 fps, as the video fixtures use it. */
async function greysVideo(): Promise<{
	asset: Asset;
	bytes: Uint8Array;
	file: string;
	frames: number;
	fps: number;
}> {
	const frames = 24;
	const fps = 30;
	const file = "assets/videos/greys.webm";
	const bytes = await encodeGreys(frames, fps);
	const asset: Asset = {
		kind: "video",
		id: "greys",
		name: "greys",
		file,
		mime: "video/webm",
		bytes: bytes.length,
		hash: sha256(bytes),
		width: 64,
		height: 64,
		duration: frames / fps,
		frameRate: fps,
	};
	return { asset, bytes, file, frames, fps };
}

async function videoFixture(): Promise<Fixture> {
	const { asset, bytes, file, frames, fps } = await greysVideo();
	const video = (id: string): TestNode => ({
		id,
		type: "video",
		data: { asset: "greys", playback: { ...DEFAULT_PLAYBACK, end: "hold" } },
	});
	const model = graph(
		[
			{ id: "time", type: "time" },
			video("now"),
			video("before"),
			{ id: "then", type: "sub" },
			{ id: "nowRead", type: "sample-texture" },
			{ id: "beforeRead", type: "sample-texture" },
			{ id: "nowX", type: "separate-vector" },
			{ id: "beforeX", type: "separate-vector" },
			{ id: "both", type: "declare", data: { types: { declare: "vec2f" } } },
		],
		[
			["time", "seconds", "now", "time"],
			["time", "seconds", "then", "a"],
			["now", VIDEO_INTERVAL, "then", "b"],
			["then", "result", "before", "time"],
			["now", "texture", "nowRead", "texture"],
			["before", "texture", "beforeRead", "texture"],
			["nowRead", "color", "nowX", "v"],
			["beforeRead", "color", "beforeX", "v"],
			["nowX", "x", "both", "x"],
			["beforeX", "x", "both", "y"],
			["both", "value", "out", "color"],
		],
		[asset],
	);

	const grey = (k: number) => Math.round((255 * k) / frames) / 255;
	const linear = (k: number) => srgbToLinear(grey(k));
	const levels = [...new Set(Array.from({ length: frames }, (_, k) => linear(k)))].sort(
		(a, b) => a - b,
	);
	let smallestStep = Infinity;
	for (let i = 1; i < levels.length; i++) {
		smallestStep = Math.min(smallestStep, (levels[i] ?? 0) - (levels[i - 1] ?? 0));
	}

	const indices = Array.from({ length: frames - 1 }, (_, j) => j + 1);
	return {
		name: "video-frames",
		model,
		expect: {
			description:
				"A video's current and previous frames are the ones asked for: each frame's red is the grey shown now and its green the one before, read at the centre.",
			size: { width: 8, height: 8 },
			format: FORMAT,
			frames: indices.map((i) => ({ time: i / fps, delta: 1 / fps, frame: i })),
			checks: indices.map((i) => ({
				kind: "pixels" as const,
				frame: i - 1,
				tolerance: { abs: smallestStep / 2, rel: 0 },
				pixels: [pixel(4, 4, linear(i), linear(i - 1))],
			})),
		},
		files: new Map([[file, bytes]]),
	};
}

// Optical flow

/** The motion of the pixel (x, y) of a canvas of `size`, in pixels, y down. */
function shiftAt(motion: Motion, x: number, y: number, { width, height }: Size): [number, number] {
	const cx = x - width / 2;
	const cy = y - height / 2;
	switch (motion.kind) {
		case "translate":
			return [motion.dx, motion.dy];
		case "zoom":
			return [cx * motion.rate, cy * motion.rate];
		case "rotate":
			return [-cy * motion.rate, cx * motion.rate];
		case "disc":
			return Math.hypot(cx, cy) < motion.radius ? motion.inside : motion.outside;
	}
}

function hash(x: number, y: number, seed: number): number {
	let h = (Math.imul(x, 374761393) + Math.imul(y, 668265263) + Math.imul(seed, 1073741823)) | 0;
	h = Math.imul(h ^ (h >>> 13), 1274126177);
	return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
}

function valueNoise(x: number, y: number, seed: number): number {
	const xi = Math.floor(x);
	const yi = Math.floor(y);
	const ease = (t: number) => t * t * t * (t * (t * 6 - 15) + 10);
	const fx = ease(x - xi);
	const fy = ease(y - yi);
	const a = hash(xi, yi, seed);
	const b = hash(xi + 1, yi, seed);
	const c = hash(xi, yi + 1, seed);
	const d = hash(xi + 1, yi + 1, seed);
	return a + (b - a) * fx + (c - a) * fy + (a - b - c + d) * fx * fy;
}

/** Detail at every scale, as photographs have. */
function natural(x: number, y: number): number {
	let value = 0.5;
	let amplitude = 0.5;
	let frequency = 1 / 160;
	for (let octave = 0; octave < 6; octave++) {
		value += amplitude * (valueNoise(x * frequency, y * frequency, octave + 1) - 0.5);
		amplitude *= 0.55;
		frequency *= 2.03;
	}
	return value;
}

/** `natural`, with large areas of one colour. */
function withFlatAreas(x: number, y: number): number {
	return valueNoise(x / 260, y / 260, 99) > 0.55 ? 0.62 : natural(x, y);
}

/** Random, but the same on every run. */
function randomNumbers(seed: number): () => number {
	let state = seed;
	return () => {
		state = (state + 0x6d2b79f5) | 0;
		let t = Math.imul(state ^ (state >>> 15), 1 | state);
		t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
		return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
	};
}

type Scene = {
	name: string;
	motion: Motion;
	texture?: (x: number, y: number) => number;
	/** What the current frame's brightness is multiplied by. */
	gain?: number;
	/** The amplitude of the noise of each frame, of 1. */
	noise?: number;
	values?: Record<string, number>;
	mean: number;
	bad: number;
};

const translate = (dx: number, dy: number): Motion => ({ kind: "translate", dx, dy });
const ZOOM: Motion = { kind: "zoom", rate: 0.03 };
const ROTATION: Motion = { kind: "rotate", rate: 0.03 };
const LAYERS: Motion = {
	kind: "disc",
	radius: 540 / 4,
	inside: [10, 0],
	outside: [-4, 2],
};

const SCENES: Scene[] = [
	{ name: "flow-0-6-px", motion: translate(0.5, -0.3), mean: 0.08, bad: 0.001 },
	{ name: "flow-2-3-px", motion: translate(2, 1.2), mean: 0.08, bad: 0.001 },
	{ name: "flow-9-px", motion: translate(8, -5), mean: 0.1, bad: 0.002 },
	{ name: "flow-32-px", motion: translate(28, -16), mean: 0.3, bad: 0.01 },
	{ name: "flow-zoom", motion: ZOOM, mean: 0.1, bad: 0.002 },
	{ name: "flow-rotation", motion: ROTATION, mean: 0.1, bad: 0.002 },
	{ name: "flow-two-layers", motion: LAYERS, mean: 0.6, bad: 0.11 },
	{
		name: "flow-noise",
		motion: translate(2, 1.2),
		noise: 0.01,
		mean: 0.2,
		bad: 0.005,
	},
	{
		name: "flow-flat-areas",
		motion: translate(2, 1.2),
		texture: withFlatAreas,
		noise: 0.01,
		mean: 0.7,
		bad: 0.25,
	},
	{
		name: "flow-2-percent-brighter",
		motion: translate(2, 1.2),
		gain: 1.02,
		mean: 0.1,
		bad: 0.002,
	},
	{
		name: "flow-10-percent-brighter",
		motion: translate(2, 1.2),
		gain: 1.1,
		mean: 0.2,
		bad: 0.01,
	},
	{
		name: "flow-16-iterations-window-2",
		motion: ZOOM,
		values: { Iterations: 16, Window: 2 },
		mean: 0.2,
		bad: 0.005,
	},
];

const TIMING_SCENE: Scene = { name: "flow-time-1080p", motion: translate(2, 1.2), mean: 0, bad: 0 };

/** Two 8-bit RGBA PNGs: the previous and current frames of `scene`. */
function renderPair(scene: Scene, size: Size): { previous: Uint8Array; current: Uint8Array } {
	const { width, height } = size;
	const { motion, texture = natural, gain = 1, noise = 0 } = scene;
	const before = new Uint8ClampedArray(width * height * 4);
	const after = new Uint8ClampedArray(width * height * 4);
	const random = randomNumbers(1);
	const grain = () => noise * (random() + random() - 1);
	for (let y = 0; y < height; y++) {
		for (let x = 0; x < width; x++) {
			const [dx, dy] = shiftAt(motion, x + 0.5, y + 0.5, size);
			const a = texture(x + 0.5, y + 0.5) + grain();
			const b = texture(x + 0.5 - dx, y + 0.5 - dy) * gain + grain();
			const i = (y * width + x) * 4;
			// Clamped and rounded by the typed array, as the canvas did.
			before.fill(a * 255, i, i + 3);
			after.fill(b * 255, i, i + 3);
			before[i + 3] = after[i + 3] = 255;
		}
	}
	return { previous: encodePng(width, height, before), current: encodePng(width, height, after) };
}

function flowFixture(scene: Scene, size: Size, timed: boolean): Fixture {
	const { previous, current } = renderPair(scene, size);
	const files = new Map([
		["assets/images/previous.png", previous],
		["assets/images/current.png", current],
	]);
	const model = opticalFlow(size, [previous, current], scene.values);
	const description = `Optical Flow of ${scene.name.replace(/^flow-/, "").replace(/-/g, " ")} at ${String(size.width)} by ${String(size.height)}: the flow it draws matches the motion of the frames.`;
	return {
		name: timed ? "flow-time-1080p" : scene.name,
		model,
		expect: {
			description: timed
				? "Optical Flow's time at 1920 by 1080, measured and not checked."
				: description,
			size,
			format: FORMAT,
			checks: timed
				? []
				: [
						{
							kind: "flow",
							motion: scene.motion,
							margin: 80,
							maxMean: scene.mean,
							maxOff: scene.bad,
						},
					],
			timed,
		},
		files,
	};
}

// Block Motion

/** Block Motion's scenes: shifts, a whole one found to a few hundredths of a pixel away from edges. */
const BLOCK_SCENES: Scene[] = [
	// Whole vectors would be at least 0.56 px off this shift.
	{ name: "block-subpixel", motion: translate(3.25, 2.5), mean: 0.35, bad: 0.01 },
	{ name: "block-2-1-px", motion: translate(2, 1), mean: 0.06, bad: 0.003 },
	{ name: "block-9-px", motion: translate(8, -5), mean: 0.055, bad: 0.001 },
	{
		name: "block-32-px",
		motion: translate(28, -16),
		values: { Radius: 32 },
		mean: 0.06,
		bad: 0.001,
	},
	{ name: "block-noise", motion: translate(2, 1), noise: 0.01, mean: 0.4, bad: 0.015 },
	// Motion that changes: at the edge of something moving by itself, and across the picture.
	{ name: "block-two-layers", motion: LAYERS, mean: 0.45, bad: 0.07 },
	{
		name: "block-two-layers-16",
		motion: LAYERS,
		values: { "Block Size": 16 },
		mean: 0.7,
		bad: 0.07,
	},
	{ name: "block-zoom", motion: ZOOM, mean: 0.22, bad: 0.003 },
	{ name: "block-rotation", motion: ROTATION, mean: 0.22, bad: 0.008 },
	// Search's second variant, fast.
	{
		name: "block-fast-9-px",
		motion: translate(8, -5),
		values: { Search: 1 },
		mean: 0.06,
		bad: 0.001,
	},
	{
		name: "block-fast-32-px",
		motion: translate(28, -16),
		values: { Radius: 32, Search: 1 },
		mean: 0.06,
		bad: 0.001,
	},
	{ name: "block-fast-two-layers", motion: LAYERS, values: { Search: 1 }, mean: 0.45, bad: 0.05 },
	{
		name: "block-fast-two-layers-16",
		motion: LAYERS,
		values: { "Block Size": 16, Search: 1 },
		mean: 0.8,
		bad: 0.08,
	},
	{
		name: "block-flat-areas",
		motion: translate(2, 1),
		texture: withFlatAreas,
		noise: 0.01,
		// A flat area's motion can't be known: the penalty holds most of it still.
		mean: 2.4,
		bad: 0.45,
	},
];

/** Block Motion's time at 1080p, for blocks of `block` pixels and a radius of 16. */
function blockTimingFixture(block: number): Fixture {
	const size = { width: 1920, height: 1080 };
	const { previous, current } = renderPair(TIMING_SCENE, size);
	return {
		name: `block-time-1080p-${String(block)}`,
		model: opticalFlow(
			size,
			[previous, current],
			{ "Block Size": block, Radius: 16 },
			"std-block-motion",
		),
		expect: {
			description: `Block Motion's time at 1920 by 1080 with blocks of ${String(block)} pixels and a radius of 16.`,
			size,
			format: FORMAT,
			backends: {
				webgl2: "Compute passes need WebGPU: WebGL 2 has no compute, so this fixture runs on WebGPU alone.",
			},
			checks: [
				{
					kind: "flow",
					motion: TIMING_SCENE.motion,
					margin: 80,
					maxMean: 0.35,
					maxOff: 0.01,
				},
			],
			timed: true,
		},
		files: new Map([
			["assets/images/previous.png", previous],
			["assets/images/current.png", current],
		]),
	};
}

function blockFixture(scene: Scene): Fixture {
	const size = { width: 960, height: 540 };
	const { previous, current } = renderPair(scene, size);
	return {
		name: scene.name,
		model: opticalFlow(size, [previous, current], scene.values, "std-block-motion"),
		expect: {
			description: `Block Motion of ${scene.name.replace(/^block-/, "").replace(/-/g, " ")} at ${String(size.width)} by ${String(size.height)}: the flow it draws matches the motion of the frames.`,
			size,
			format: FORMAT,
			backends: {
				webgl2: "Compute passes need WebGPU: WebGL 2 has no compute, so this fixture runs on WebGPU alone.",
			},
			checks: [
				{
					kind: "flow",
					motion: scene.motion,
					margin: 80,
					maxMean: scene.mean,
					maxOff: scene.bad,
				},
			],
		},
		files: new Map([
			["assets/images/previous.png", previous],
			["assets/images/current.png", current],
		]),
	};
}

/**
 * Block Motion on sizes that are no multiple of the block size, at full size or at
 * the quarter size of its coarse search, of a whole shift.
 */
function blockSizeFixture(
	width: number,
	height: number,
	block: number,
	{ texture, margin = block + 4 }: { texture?: Scene["texture"]; margin?: number } = {},
): Fixture {
	const size = { width, height };
	const motion = translate(4, -2);
	const { previous, current } = renderPair({ name: "", motion, texture, mean: 0, bad: 0 }, size);
	const name = `block-size-${String(width)}x${String(height)}-${String(block)}`;
	return {
		name,
		model: opticalFlow(size, [previous, current], { "Block Size": block }, "std-block-motion"),
		expect: {
			description: `Block Motion at ${String(width)} by ${String(height)} with blocks of ${String(block)} pixels: every block away from the edges finds the shift.`,
			size,
			format: FORMAT,
			backends: COMPUTE_BACKENDS,
			checks: [{ kind: "flow", motion, margin, maxMean: 0.05, maxOff: 0.001 }],
		},
		files: new Map([
			["assets/images/previous.png", previous],
			["assets/images/current.png", current],
		]),
	};
}

/** A motion group drawing its Flow output, between two image assets. */
function opticalFlow(
	size: Size,
	[previous, current]: [Uint8Array, Uint8Array],
	values: Record<string, number> = {},
	flow = "std-optical-flow",
): GraphModel {
	return graph(
		[
			{ id: "previous", type: "image", data: { asset: "previous" } },
			{ id: "current", type: "image", data: { asset: "current" } },
			{
				id: "flow",
				type: "node-group",
				group: flow,
				data: {
					values: Object.fromEntries(
						Object.entries(values).map(([k, v]) => [socket(flow, "inputs", k), v]),
					),
				},
			},
			{ id: "read", type: "sample-texture" },
		],
		[
			["previous", "texture", "flow", socket(flow, "inputs", "Previous")],
			["current", "texture", "flow", socket(flow, "inputs", "Current")],
			["flow", socket(flow, "outputs", "Flow"), "read", "texture"],
			["read", "color", "out", "color"],
		],
		[imageAsset("previous", size, previous), imageAsset("current", size, current)],
	);
}

function imageAsset(id: string, { width, height }: Size, bytes: Uint8Array): Asset {
	return {
		kind: "image",
		id,
		name: id,
		file: `assets/images/${id}.png`,
		mime: "image/png",
		bytes: bytes.length,
		hash: sha256(bytes),
		width,
		height,
	};
}

// PNG

function sha256(bytes: Uint8Array): string {
	return createHash("sha256").update(bytes).digest("hex");
}

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
	let c = n;
	for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
	return c >>> 0;
});

function crc32(bytes: Uint8Array): number {
	let c = 0xffffffff;
	for (const byte of bytes) c = (CRC_TABLE[(c ^ byte) & 0xff] ?? 0) ^ (c >>> 8);
	return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type: string, data: Uint8Array): Uint8Array {
	const out = new Uint8Array(12 + data.length);
	const view = new DataView(out.buffer);
	view.setUint32(0, data.length);
	for (let i = 0; i < 4; i++) out[4 + i] = type.charCodeAt(i);
	out.set(data, 8);
	view.setUint32(8 + data.length, crc32(out.subarray(4, 8 + data.length)));
	return out;
}

/** 8 bits a channel, RGBA, no filtering. */
function encodePng(width: number, height: number, rgba: Uint8ClampedArray): Uint8Array {
	const stride = width * 4;
	const scanlines = new Uint8Array((stride + 1) * height);
	for (let y = 0; y < height; y++) {
		scanlines.set(rgba.subarray(y * stride, (y + 1) * stride), y * (stride + 1) + 1);
	}
	const header = new Uint8Array(13);
	const view = new DataView(header.buffer);
	view.setUint32(0, width);
	view.setUint32(4, height);
	header[8] = 8;
	header[9] = 6;
	const chunks = [
		new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
		pngChunk("IHDR", header),
		pngChunk("IDAT", deflateSync(scanlines, { level: 9 })),
		pngChunk("IEND", new Uint8Array()),
	];
	const total = chunks.reduce((sum, chunk) => sum + chunk.length, 0);
	const png = new Uint8Array(total);
	let offset = 0;
	for (const chunk of chunks) {
		png.set(chunk, offset);
		offset += chunk.length;
	}
	return png;
}

// Groups under test, set up in group text

/** Expected pixels of a region of the canvas, rows down: what's left unset isn't compared. */
class Expected {
	readonly data: Float32Array;

	constructor(readonly region: { x: number; y: number; width: number; height: number }) {
		this.data = new Float32Array(region.width * region.height * 4).fill(NaN);
	}

	set(x: number, y: number, rgba: readonly number[]) {
		this.data.set(rgba, ((y - this.region.y) * this.region.width + x - this.region.x) * 4);
	}
}

type ImageLimits = { maxMean?: number; maxError?: number };

/**
 * A project drawing the output `result` of the last group of `source`, group text,
 * with the image of each input's name linked to it. `expected` adds an image check
 * of its own file each.
 */
function textFixture(
	name: string,
	source: string,
	images: Painted[],
	expect: ExpectFile,
	expected: [image: Expected, limits: ImageLimits, frame?: number][] = [],
): Fixture {
	const built = buildGroupText(source, []);
	if (!built.ok) {
		throw new Error(`${name}: ${built.errors.map((e) => JSON.stringify(e)).join("\n")}`);
	}
	const test = built.entries.at(-1);
	if (!test) throw new Error(`${name} has no group`);
	const handle = (side: "inputs" | "outputs", key: string) => {
		const found = test.definition[side].find((h) => h.key === key);
		if (!found) throw new Error(`${name}: the group has no ${key}`);
		return found.id;
	};
	const model = graph(
		[
			...images.map(({ asset }): TestNode => ({
				id: asset.id,
				type: "image",
				data: { asset: asset.id },
			})),
			{ id: "test", type: "node-group", group: test.id },
		],
		[
			...images.map(({ asset }): TestLink => [
				asset.id,
				"texture",
				"test",
				handle("inputs", asset.id),
			]),
			["test", handle("outputs", "result"), "out", "color"],
		],
		images.map(({ asset }) => asset),
		// Through JSON, as a project file would hold them: the built type is the wire's saved form.
		JSON.parse(
			JSON.stringify(
				Object.fromEntries(built.entries.map((entry) => [entry.id, entry.definition])),
			),
		) as GraphProject["definitions"],
	);
	const files = new Map(images.map(({ asset, bytes }) => [asset.file, bytes]));
	const checks = [...expect.checks];
	for (const [i, [image, limits, frame]] of expected.entries()) {
		const file = expected.length === 1 ? "expected.rgba32f" : `expected-${String(i)}.rgba32f`;
		files.set(file, new Uint8Array(image.data.buffer));
		checks.push({ kind: "image", file, region: image.region, frame, ...limits });
	}
	return { name, model, expect: { ...expect, checks }, files };
}

/** A linear colour as the nearest the 8 bits of an sRGB image hold. */
const stored = (value: number) => Math.round(linearToSrgb(Math.min(Math.max(value, 0), 1)) * 255);
const decoded = (value: number) => srgbToLinear(stored(value) / 255);

/** An image of linear colours, opaque. */
function linearImage(
	id: string,
	size: Size,
	colour: (x: number, y: number) => readonly [number, number, number],
): Painted {
	return painted(id, size, (x, y) => {
		const [r, g, b] = colour(x, y);
		return [stored(r), stored(g), stored(b), 255];
	});
}

// Motion Blur

/**
 * A striped box of 40 by 56 pixels in the middle of a still checkerboard, the box
 * moving `velocity` pixels a frame to the right.
 */
function blurScene({ width, height }: Size, velocity: number) {
	const inside = (x: number, y: number) =>
		Math.abs(x - width / 2) < 20 && Math.abs(y - height / 2) < 28;
	const back = (x: number, y: number): [number, number, number] =>
		(Math.floor(x / 16) + Math.floor(y / 16)) % 2 === 0 ? [0.2, 0.3, 0.45] : [0.05, 0.1, 0.2];
	const front = (x: number): [number, number, number] =>
		Math.abs(x - width / 2) < 6 ? [1, 0.9, 0.6] : [0.9, 0.5, 0.1];
	const seen = (x: number, y: number) => (inside(x, y) ? front(x) : back(x, y));
	/** The colour of the pixel at (x, y) exposed while the box crosses `velocity` pixels. */
	const exposed = (x: number, y: number): [number, number, number, number] => {
		const rgba: [number, number, number, number] = [0, 0, 0, 1];
		const samples = 256;
		for (let i = 0; i < samples; i++) {
			const at = x + 0.5 + ((i + 0.5) / samples - 0.5) * velocity;
			const colour = inside(at, y + 0.5) ? front(at) : back(x + 0.5, y + 0.5);
			for (let k = 0; k < 3; k++)
				rgba[k] = (rgba[k] ?? 0) + decoded(colour[k] ?? 0) / samples;
		}
		return rgba;
	};
	const size = { width, height };
	return {
		images: [
			linearImage("image", size, (x, y) => seen(x + 0.5, y + 0.5)),
			painted("mask", size, (x, y) => (inside(x + 0.5, y + 0.5) ? WHITE : BLACK)),
		],
		inside,
		exposed,
	};
}

/**
 * The box's flow, `velocity` pixels of the image, and Motion Blur with 64 even samples,
 * drawing `result`.
 */
function blurText({ width }: Size, velocity: number, result = "made.color"): string {
	return `group test-blur {
  in image: texture
  in mask: texture
  let moving = sample_texture(mask, uv(), closest, clamp, 0).color.x
  let flow = render @size(scale(1, like = mask)) {
    @format(rgba32float) out vectors = vec4f(${String(velocity / width)}, 0, 0, 0) * moving
  }
  let made = motion_blur(image, flow.vectors, shutter = 1.0, samples = 64, jitter = 0.0, max_blur = 0.5)
  out result = ${result}
}`;
}

function motionBlurFixtures(): Fixture[] {
	const size = { width: 192, height: 128 };
	const velocity = 48;

	const box = blurScene(size, velocity);
	const swept = new Expected({ x: 28, y: 0, width: 136, height: 128 });
	for (let y = 0; y < size.height; y++) {
		for (let x = 28; x < 164; x++) {
			if (!box.inside(x + 0.5, y + 0.5)) swept.set(x, y, box.exposed(x, y));
		}
	}

	// The difference from the input as the GPU decodes it.
	const unchanged = new Expected({ x: 0, y: 0, ...size });
	unchanged.data.fill(0);

	// A canvas a third of the image: each of its pixels' centres is one of the image's.
	const large = { width: 192, height: 132 };
	const canvas = { width: 64, height: 44 };
	const scaledScene = blurScene(large, velocity);
	const scaled = new Expected({ x: 0, y: 0, ...canvas });
	for (let y = 0; y < canvas.height; y++) {
		for (let x = 0; x < canvas.width; x++) {
			const [ix, iy] = [3 * x + 1, 3 * y + 1];
			const near = Math.abs(ix + 0.5 - large.width / 2) <= 20 + velocity;
			if (near && !scaledScene.inside(ix + 0.5, iy + 0.5)) {
				scaled.set(x, y, scaledScene.exposed(ix, iy));
			}
		}
	}

	const frame = { format: "rgba32float" as const, checks: [] };
	return [
		textFixture(
			"motion-blur-box",
			blurText(size, velocity),
			box.images,
			{
				description:
					"Motion Blur of a box moving 48 pixels over a still checkerboard: the area it sweeps over outside its own matches the exact exposure.",
				size,
				...frame,
			},
			[[swept, { maxMean: 0.001 }]],
		),
		textFixture(
			"motion-blur-still",
			blurText(size, 0, "abs(made.color - sample_texture(image, uv()).color)"),
			box.images,
			{
				description: "Motion Blur without motion gives its input back.",
				size,
				...frame,
			},
			[[unchanged, { maxError: 1e-6 }]],
		),
		textFixture(
			"motion-blur-scaled",
			blurText(large, velocity),
			scaledScene.images,
			{
				description:
					"Motion Blur of an image three times the canvas's size: its blur is that of the image's pixels, so it matches the exact exposure at the image's scale.",
				size: canvas,
				...frame,
			},
			[[scaled, { maxMean: 0.001 }]],
		),
	];
}

// Global Motion and Stabilize

const GLOBAL_SIZE = { width: 384, height: 256 };

/**
 * A camera's motion from the previous frame to the current one, about the centre in pixels
 * with y up: a turn of `turn` degrees and a zoom of `zoom`, then a shift of (x, y).
 */
type CameraMotion = { x?: number; y?: number; turn?: number; zoom?: number };

/** Where the pixel now at (x, y), about the centre with y up, was in the previous frame. */
function wasAt({ x = 0, y = 0, turn = 0, zoom = 1 }: CameraMotion, px: number, py: number) {
	const c = Math.cos((turn * Math.PI) / 180) / zoom;
	const s = Math.sin((turn * Math.PI) / 180) / zoom;
	return [c * (px - x) + s * (py - y), c * (py - y) - s * (px - x)] as const;
}

/** An image of `shade` at places about its centre with y up, grey. */
function greyImage(id: string, size: Size, shade: (x: number, y: number) => number): Painted {
	return painted(id, size, (x, y) => {
		const value = Math.min(
			Math.max(shade(x + 0.5 - size.width / 2, size.height / 2 - y - 0.5), 0),
			1,
		);
		const byte = Math.round(value * 255);
		return [byte, byte, byte, 255];
	});
}

/**
 * Strong detail at sizes several pixels wide, which images sampled at their pixels keep:
 * a camera's blocks need detail to be trusted, and finer than this moves unevenly when
 * sampled between pixels.
 */
function detailed(x: number, y: number): number {
	const octave = (width: number, seed: number) => valueNoise(x / width, y / width, seed) - 0.5;
	return 0.5 + 0.7 * octave(48, 11) + 0.55 * octave(21, 12) + 0.45 * octave(10, 13);
}

/** `natural` at a place about the centre with y up. */
const textured = (x: number, y: number) => natural(x + 512, 512 - y);

type CameraScene = {
	motion: CameraMotion;
	noise?: number;
	/** The middle third of the width, a little to the right, moving this way by itself. */
	foreground?: [number, number];
	black?: boolean;
};

function cameraFrames({ motion, noise = 0, foreground, black = false }: CameraScene) {
	const random = randomNumbers(7);
	const grain = () => noise * (random() - 0.5);
	const front = (x: number, y: number) => detailed(x + 900, y - 700);
	const inFront = (x: number) => Math.abs(x - 40) < GLOBAL_SIZE.width / 6;
	const frame = (
		id: string,
		background: (x: number, y: number) => number,
		moved: [number, number],
	) =>
		greyImage(id, GLOBAL_SIZE, (x, y) => {
			if (black) return 0;
			const [fx, fy] = [x - moved[0], y - moved[1]];
			return (foreground && inFront(fx) ? front(fx, fy) : background(x, y)) + grain();
		});
	return [
		frame("current", (x, y) => detailed(...wasAt(motion, x, y)), foreground ?? [0, 0]),
		frame("previous", detailed, [0, 0]),
	];
}

/** Global Motion over Block Motion's blocks of 8, drawing `result`. */
function globalText(result: string): string {
	return `group test-global-motion {
  in current: texture
  in previous: texture
  let blocks = block_motion(current, previous, block = 8, radius = 16, smooth = false)
  let found = global_motion(blocks.vectors, current, previous)
  out result = ${result}
}`;
}

type CameraTolerance = { shift: number; turn: number; zoom: number };

/** Motion and Transform side by side, against the camera's motion. */
function cameraFixture(
	name: string,
	what: string,
	scene: CameraScene,
	tolerance: CameraTolerance,
	confidence?: number,
): Fixture {
	const { width, height } = GLOBAL_SIZE;
	const [wasX, wasY] = wasAt(scene.motion, 0, 0);
	const only = (
		x: number,
		rgba: (number | null)[],
		abs: number,
	): ExpectFile["checks"][number] => ({
		kind: "pixels",
		tolerance: { abs, rel: 0 },
		pixels: [rgbaPixel(x, 0, rgba as number[])],
	});
	const checks = [
		only(0, [-wasX / width, null, null, null], tolerance.shift / width),
		only(0, [null, -wasY / height, null, null], tolerance.shift / height),
		only(
			1,
			[((scene.motion.turn ?? 0) * Math.PI) / 180, null, null, null],
			(tolerance.turn * Math.PI) / 180,
		),
		only(1, [null, scene.motion.zoom ?? 1, null, null], tolerance.zoom),
	];
	if (confidence !== undefined) checks.push(only(0, [null, null, confidence, null], 0.01));
	return textFixture(
		name,
		globalText(
			"[load_texel(found.motion, vec2i(0), 0), load_texel(found.transform, vec2i(0), 0)][u32(uv().x * 2.0)]",
		),
		cameraFrames(scene),
		{
			description: `Global Motion of ${what}: its shift, turn and zoom are the camera's.`,
			size: { width: 2, height: 1 },
			format: "rgba32float",
			backends: COMPUTE_BACKENDS,
			checks,
		},
	);
}

/** The Flow output drawn on a canvas of another size and shape than the frames. */
function cameraFlowFixture(): Fixture {
	const motion = { x: 5.2, y: -2.3, turn: -0.7, zoom: 0.985 };
	const canvas = { width: 90, height: 90 };
	const flow = new Expected({ x: 0, y: 0, ...canvas });
	for (let y = 0; y < canvas.height; y++) {
		for (let x = 0; x < canvas.width; x++) {
			const px = ((x + 0.5) / canvas.width - 0.5) * GLOBAL_SIZE.width;
			const py = (0.5 - (y + 0.5) / canvas.height) * GLOBAL_SIZE.height;
			const [wx, wy] = wasAt(motion, px, py);
			flow.set(x, y, [(px - wx) / GLOBAL_SIZE.width, (py - wy) / GLOBAL_SIZE.height, NaN, 1]);
		}
	}
	return textFixture(
		"global-motion-scaled",
		globalText("found.flow"),
		cameraFrames({ motion, noise: 0.02 }),
		{
			description:
				"Global Motion's Flow of frames of another size and shape than the canvas: each pixel's motion is the camera's at its place in the frames.",
			size: canvas,
			format: "rgba32float",
			backends: COMPUTE_BACKENDS,
			checks: [],
		},
		// The shift's tolerance, and the turn's and zoom's at the corners, 231 pixels out.
		[[flow, { maxError: 0.13 / GLOBAL_SIZE.width }]],
	);
}

function globalMotionFixtures(): Fixture[] {
	return [
		cameraFixture(
			"global-motion-shift",
			"a shift of 3.4 and 2.7 pixels",
			{ motion: { x: 3.4, y: 2.7 } },
			{ shift: 0.03, turn: 0.01, zoom: 3e-4 },
		),
		cameraFixture(
			"global-motion-similarity",
			"a shift, turn and zoom out, with noise",
			{ motion: { x: 5.2, y: -2.3, turn: -0.7, zoom: 0.985 }, noise: 0.02 },
			{ shift: 0.02, turn: 0.01, zoom: 3e-4 },
		),
		cameraFixture(
			"global-motion-foreground",
			"a camera shifting, turning and zooming behind something a third of the width that moves by itself",
			{ motion: { x: 4, y: 3, turn: 0.8, zoom: 1.01 }, noise: 0.02, foreground: [-9, 5] },
			{ shift: 0.05, turn: 0.02, zoom: 6e-4 },
		),
		cameraFixture(
			"global-motion-still",
			"two equal frames",
			{ motion: {} },
			{ shift: 0.01, turn: 0.002, zoom: 3e-5 },
			1,
		),
		cameraFixture(
			"global-motion-black",
			"two black frames",
			{ motion: {}, black: true },
			{ shift: 0, turn: 0, zoom: 0 },
			0,
		),
		cameraFlowFixture(),
	];
}

/** The shaking camera's pose at video frame `n` from 0: pixels, y up, and radians. */
function shake(n: number) {
	return {
		x: 6 * Math.sin(1.7 * n) + 1.5 * n,
		y: 5 * Math.sin(2.3 * n),
		turn: 0.6 * Math.sin(1.1 * n) * (Math.PI / 180),
	};
}

/** The video, larger than its frames by what the camera moves over. */
const SHAKEN = { width: 448, height: 320 };

/**
 * `shake` filmed at 30 frames a second from the image, then stabilised, with the
 * correction in the top left pixel.
 */
function stabilizeText(call: string): string {
	const { width, height } = GLOBAL_SIZE;
	return `group test-stabilize {
  in image: texture
  let n = floor(time().seconds * 30.0 + 0.001)
  let shift = vec2f(6.0 * sin(1.7 * n) + 1.5 * n, 5.0 * sin(2.3 * n))
  let turn = 0.6 * sin(1.1 * n) * ${String(Math.PI / 180)}
  let p = vec2f(floor(uv().x * ${String(width)}.0) + 0.5 - ${String(width / 2)}.0, floor(uv().y * ${String(height)}.0) + 0.5 - ${String(height / 2)}.0)
  let q = p - shift
  let was = vec2f(cos(turn) * q.x + sin(turn) * q.y, cos(turn) * q.y - sin(turn) * q.x)
  let seen = sample_texture(image, was / vec2f(${String(SHAKEN.width)}, ${String(SHAKEN.height)}) + 0.5).color
  let video = render @size(px(${String(width)}, ${String(height)})) { out color = seen }
  let still = stabilize(video.color, ${call})
  let corner = uv().x * resolution().x < 1.0 && (1.0 - uv().y) * resolution().y < 1.0
  out result = select(still.color, load_texel(still.correction, vec2i(0), 0), corner)
}`;
}

/**
 * The correction after each frame of `list` against the true camera: C its pose, S the
 * output camera's, which follows C by `1 - exp(-delta / smoothing)`, and the correction
 * C S^-1, as complex numbers with places in heights from the centre.
 */
function corrections(list: FixtureFrame[], smoothing: number | undefined): Rgba[] {
	let [sk, ski, st, sti] = [1, 0, 0, 0];
	return list.map(({ time, delta }, i) => {
		const pose = shake(Math.floor(time * 30 + 0.001));
		const [ck, cki] = [Math.cos(pose.turn), Math.sin(pose.turn)];
		const [ct, cti] = [pose.x / GLOBAL_SIZE.height, pose.y / GLOBAL_SIZE.height];
		// A simulation's first step has no time behind it.
		const share = smoothing === undefined || i === 0 ? 0 : 1 - Math.exp(-delta / smoothing);
		sk += (ck - sk) * share;
		ski += (cki - ski) * share;
		st += (ct - st) * share;
		sti += (cti - sti) * share;
		const norm = sk * sk + ski * ski;
		const ek = (ck * sk + cki * ski) / norm;
		const eki = (cki * sk - ck * ski) / norm;
		return [ek, eki, ct - (ek * st - eki * sti), cti - (ek * sti + eki * st)];
	});
}

type FixtureFrame = NonNullable<GpuFixture["frames"]>[number];

/** Frames drawn `deltas` seconds apart, the first at time 0. */
function drawnAfter(deltas: number[]): FixtureFrame[] {
	let time = 0;
	return deltas.map((delta, frame) => {
		if (frame > 0) time += delta;
		return { time, delta, frame };
	});
}

/** The corner pixel against the correction, the shift within `pixels` and the turn and zoom within `matrix`. */
function correctionChecks(
	[k, ki, x, y]: Rgba,
	frame: number,
	pixels: number,
	matrix: number,
): ExpectFile["checks"] {
	return [
		{
			kind: "pixels",
			frame,
			tolerance: { abs: matrix, rel: 0 },
			pixels: [{ x: 0, y: 0, rgba: [k, ki, null, null] }],
		},
		{
			kind: "pixels",
			frame,
			tolerance: { abs: pixels / GLOBAL_SIZE.height, rel: 0 },
			pixels: [{ x: 0, y: 0, rgba: [null, null, x, y] }],
		},
	];
}

function stabilizeFixtures(): Fixture[] {
	const image = () => greyImage("image", SHAKEN, textured);
	const expect = { format: "rgba32float" as const, backends: COMPUTE_BACKENDS };

	const locked = drawnAfter(Array.from({ length: 12 }, () => 1 / 30));
	// The first frame, away from its edges, which the camera leaves.
	const first = new Expected({ x: 60, y: 40, width: 264, height: 176 });
	for (let y = 40; y < 216; y++) {
		for (let x = 60; x < 324; x++) {
			const byte = Math.round(
				Math.min(Math.max(textured(x + 0.5 - 192, 128 - y - 0.5), 0), 1) * 255,
			);
			const value = srgbToLinear(byte / 255);
			first.set(x, y, [value, value, value, 1]);
		}
	}

	// Drawn at uneven times, from half to twice the video's frame time.
	const uneven = drawnAfter(
		Array.from({ length: 24 }, (_, i) => [1 / 60, 1 / 60, 1 / 30, 1 / 120, 1 / 60][i % 5] ?? 0),
	);
	const smoothed = corrections(uneven, 0.1);

	return [
		textFixture(
			"stabilize-locked",
			stabilizeText("mode = locked, zoom = 1.0"),
			[image()],
			{
				...expect,
				description:
					"Stabilize, locked, of a shaking and panning camera over 12 frames: the correction is the camera's pose, and the picture is the first frame's.",
				size: GLOBAL_SIZE,
				frames: locked,
				checks: correctionChecks(
					corrections(locked, undefined)[11] ?? BLACK,
					11,
					0.06,
					3e-4,
				),
			},
			[[first, { maxMean: 0.02 }]],
		),
		textFixture("stabilize-smoothed", stabilizeText("smoothing = 0.1, zoom = 1.0"), [image()], {
			...expect,
			description:
				"Stabilize, smoothed over 0.1 s, of a 30 frames a second video drawn at uneven, mostly shorter, frame times on a canvas of another size and shape: the correction follows the true camera's path by the time passed.",
			size: { width: 40, height: 40 },
			frames: uneven,
			checks: [8, 16, 23].flatMap((i) =>
				correctionChecks(smoothed[i] ?? BLACK, i, 0.1, 5e-4),
			),
		}),
		textFixture(
			"stabilize-locked-half",
			stabilizeText("mode = locked, zoom = 1.0, motion_resolution = half"),
			[image()],
			{
				...expect,
				description:
					"Stabilize, locked, with motion estimated at half the resolution, of the same camera: further off the camera's pose than at full resolution.",
				size: GLOBAL_SIZE,
				frames: locked,
				checks: correctionChecks(
					corrections(locked, undefined)[11] ?? BLACK,
					11,
					0.2,
					1.5e-3,
				),
			},
			[[first, { maxMean: 0.03 }]],
		),
		stabilizeStepFixture(),
	];
}

/** Made-up motions, the camera paths computed here from the same numbers. */
function stabilizeStepFixture(): Fixture {
	const aspect = 1.5;
	const smoothing = 0.1;
	const list = drawnAfter(
		Array.from({ length: 60 }, (_, i) => [1 / 60, 1 / 30, 1 / 24, 1 / 144][i % 4] ?? 0),
	);
	let [ck, cki, ct, cti] = [1, 0, 0, 0];
	let [sk, ski, st, sti] = [1, 0, 0, 0];
	const paths: Rgba[] = list.map(({ delta }, i) => {
		const n = i + 1;
		// Below the confidence needed, every seventh motion is left out.
		if (n % 7 !== 0) {
			const angle = 0.02 * Math.sin(0.7 * n);
			const zoom = 1 + 0.01 * Math.sin(1.9 * n);
			const [k, ki] = [zoom * Math.cos(angle), zoom * Math.sin(angle)];
			const tx = ct + (0.01 * Math.sin(1.3 * n) + 0.004) * aspect;
			const ty = cti + 0.008 * Math.cos(2.1 * n);
			[ck, cki] = [k * ck - ki * cki, k * cki + ki * ck];
			[ct, cti] = [k * tx - ki * ty, k * ty + ki * tx];
		}
		const share = i === 0 ? 0 : 1 - Math.exp(-delta / smoothing);
		sk += (ck - sk) * share;
		ski += (cki - ski) * share;
		st += (ct - st) * share;
		sti += (cti - sti) * share;
		const norm = sk * sk + ski * ski;
		const ek = (ck * sk + cki * ski) / norm;
		const eki = (cki * sk - ck * ski) / norm;
		return [ek, eki, ct - (ek * st - eki * sti), cti - (ek * sti + eki * st)];
	});
	return textFixture(
		"stabilize-step",
		`group test-stabilize-step {
  let n = f32(time().frame) + 1.0
  let confidence = 0.9 - 0.85 * f32(u32(n) % 7u == 0u)
  let shift = render @size(px(1, 1)) {
    @format(rgba32float) out color = vec4f(0.01 * sin(1.3 * n) + 0.004, 0.008 * cos(2.1 * n), confidence, 1)
  }
  let turn = render @size(px(1, 1)) {
    @format(rgba32float) out color = vec4f(0.02 * sin(0.7 * n), 1.0 + 0.01 * sin(1.9 * n), confidence, 1)
  }
  simulate as dt {
    @format(rgba32float) @size(px(1, 1)) state correction: texture = render @size(px(1, 1)) {
      @format(rgba32float) out color = vec4f(1, 0, 0, 0)
    }
    correction = stabilize_step(correction, shift.color, turn.color, ${String(aspect)}, dt, smoothed, ${String(smoothing)}, 0.1, false)
  }
  out result = load_texel(correction, vec2i(0), 0)
}`,
		[],
		{
			description:
				"Stabilize's step over 60 frames of made-up motions at uneven frame times, every seventh not trusted: the correction matches the camera paths.",
			size: { width: 1, height: 1 },
			format: "rgba32float",
			frames: list,
			checks: [0, 9, 59].map((i) => ({
				kind: "pixels" as const,
				frame: i,
				tolerance: { abs: 1e-5, rel: 0 },
				pixels: [rgbaPixel(0, 0, paths[i] ?? BLACK)],
			})),
		},
	);
}

// Interpolate Frames

type Flat = readonly [number, number];

/**
 * A box of 44 by 56 pixels moving by `box` a frame over a background moving by `background`,
 * each textured, in pixels about the centre with y up. At time 0, the previous frame, the
 * box's centre is (-15, -6); at 1, the current frame, `box` further.
 */
function boxScene(size: Size, box: Flat, background: Flat) {
	const inside = (x: number, y: number, t: number) =>
		Math.abs(x - box[0] * t + 15) < 22 && Math.abs(y - box[1] * t + 6) < 28;
	const shade = (x: number, y: number, t: number) =>
		inside(x, y, t)
			? detailed((x - box[0] * t + 15) * 1.4 + 500, (y - box[1] * t + 6) * 1.4 - 300)
			: detailed(x - background[0] * t, y - background[1] * t);
	const mask = (id: string, t: number) =>
		greyImage(id, size, (x, y) => (inside(x, y, t) ? 1 : 0));
	return {
		images: [
			greyImage("previous", size, (x, y) => shade(x, y, 0)),
			greyImage("current", size, (x, y) => shade(x, y, 1)),
		],
		masks: [mask("mask_previous", 0), mask("mask_current", 1)],
		shade,
	};
}

/** The scene at time `t` over the pixels `margin` clear of the edges, drawn `every` image pixels. */
function drawnAt(
	canvas: Size,
	margin: number,
	shade: (x: number, y: number) => number,
	every = 1,
): Expected {
	const region = {
		x: margin,
		y: margin,
		width: canvas.width - 2 * margin,
		height: canvas.height - 2 * margin,
	};
	const expected = new Expected(region);
	const middle = (every - 1) / 2;
	for (let y = margin; y < canvas.height - margin; y++) {
		for (let x = margin; x < canvas.width - margin; x++) {
			const px = every * x + middle + 0.5 - (every * canvas.width) / 2;
			const py = (every * canvas.height) / 2 - (every * y + middle) - 0.5;
			const value = srgbToLinear(
				Math.round(Math.min(Math.max(shade(px, py), 0), 1) * 255) / 255,
			);
			expected.set(x, y, [value, value, value, 1]);
		}
	}
	return expected;
}

/** Interpolate Frames at time 0.5 with the flows of the box's and background's motion. */
function boxFlowsText({ width, height }: Size, box: Flat, background: Flat): string {
	const uv = ([x, y]: Flat) => `vec4f(${String(x / width)}, ${String(y / height)}, 0, 0)`;
	return `group test-interpolate-box {
  in previous: texture
  in current: texture
  in mask_previous: texture
  in mask_current: texture
  let was_inside = sample_texture(mask_previous, uv(), closest, clamp, 0).color.x
  let is_inside = sample_texture(mask_current, uv(), closest, clamp, 0).color.x
  let flows = render @size(scale(1, like = current)) {
    @format(rgba32float) out forward = mix(${uv(background)}, ${uv(box)}, is_inside)
    @format(rgba32float) out backward = mix(${uv(background)}, ${uv(box)}, was_inside) * -1.0
  }
  let made = interpolate_frames(previous, current, 0.5, motion_from = flows, flow = flows.forward, reverse = flows.backward)
  out result = made.color
}`;
}

const BLOCKS_TEXT = `group test-interpolate-blocks {
  in previous: texture
  in current: texture
  let made = interpolate_frames(previous, current, 0.5, motion_from = blocks)
  out result = made.color
}`;

function interpolateFixtures(): Fixture[] {
	const size = { width: 192, height: 128 };
	const expect = { size, format: "rgba32float" as const, backends: COMPUTE_BACKENDS, checks: [] };
	const fixtures: Fixture[] = [];

	const ends = boxScene(size, [30, 12], [-7, 3]);
	const unchanged = new Expected({ x: 0, y: 0, ...size });
	unchanged.data.fill(0);
	fixtures.push(
		textFixture(
			"interpolate-ends",
			`group test-interpolate-ends {
  in previous: texture
  in current: texture
  let wrong = render @size(scale(1, like = current)) {
    @format(rgba32float) out vectors = vec4f(uv().y * 0.1, uv().x * -0.2, 0, 0)
  }
  let at_start = interpolate_frames(previous, current, 0.0, motion_from = flows, flow = wrong.vectors, reverse = wrong.vectors)
  let at_end = interpolate_frames(previous, current, 1.0, motion_from = flows, flow = wrong.vectors, reverse = wrong.vectors)
  let start_off = abs(at_start.color - sample_texture(previous, uv()).color)
  let end_off = abs(at_end.color - sample_texture(current, uv()).color)
  out result = select(end_off, start_off, uv().x < 0.5)
}`,
			ends.images,
			{
				...expect,
				description:
					"Interpolate Frames at time 0 gives the previous frame and at 1 the current one, whatever the flows: left half and right half of their differences.",
			},
			[[unchanged, { maxError: 1e-6 }]],
		),
	);

	const moving = boxScene(size, [30, 12], [-7, 3]);
	fixtures.push(
		textFixture(
			"interpolate-box",
			boxFlowsText(size, [30, 12], [-7, 3]),
			[...moving.images, ...moving.masks],
			{
				...expect,
				description:
					"Interpolate Frames halfway, with exact flows, of a box moving (30, 12) pixels over a background moving (-7, 3): the scene at that time.",
			},
			[[drawnAt(size, 0, (x, y) => moving.shade(x, y, 0.5)), { maxMean: 0.0045 }]],
		),
	);

	// The camera turns 4 degrees and zooms in 1.04 times, evenly over the time.
	const turned = (x: number, y: number, t: number) => {
		const [angle, zoom] = [(4 * t * Math.PI) / 180, 1 + 0.04 * t];
		return detailed(
			(Math.cos(angle) * x + Math.sin(angle) * y) / zoom,
			(Math.cos(angle) * y - Math.sin(angle) * x) / zoom,
		);
	};
	const whole = (4 * Math.PI) / 180;
	const [c, s] = [Math.cos(whole).toFixed(9), Math.sin(whole).toFixed(9)];
	const sizes = `vec2f(${String(size.width)}.0, ${String(size.height)}.0)`;
	fixtures.push(
		textFixture(
			"interpolate-turn",
			`group test-interpolate-turn {
  in previous: texture
  in current: texture
  let p = (uv() - 0.5) * ${sizes}
  let before = vec2f(${c} * p.x + ${s} * p.y, ${c} * p.y - ${s} * p.x) / 1.04
  let after = vec2f(${c} * p.x - ${s} * p.y, ${s} * p.x + ${c} * p.y) * 1.04
  let came = (p - before) / ${sizes}
  let goes = (p - after) / ${sizes}
  let flows = render @size(scale(1, like = current)) {
    @format(rgba32float) out forward = vec4f(came.x, came.y, 0, 0)
    @format(rgba32float) out backward = vec4f(goes.x, goes.y, 0, 0)
  }
  let made = interpolate_frames(previous, current, 0.5, motion_from = flows, flow = flows.forward, reverse = flows.backward)
  out result = made.color
}`,
			[
				greyImage("previous", size, (x, y) => turned(x, y, 0)),
				greyImage("current", size, (x, y) => turned(x, y, 1)),
			],
			{
				...expect,
				description:
					"Interpolate Frames halfway, with exact flows, of a picture turning 4 degrees and zooming 1.04 times: the picture at that time.",
			},
			[[drawnAt(size, 0, (x, y) => turned(x, y, 0.5)), { maxMean: 0.0035 }]],
		),
	);

	const small = boxScene(size, [10, 4], [0, 0]);

	fixtures.push(
		textFixture(
			"interpolate-blocks",
			BLOCKS_TEXT,
			small.images,
			{
				...expect,
				description:
					"Interpolate Frames halfway, with Block Motion, of a box moving (10, 4) pixels over a still background: the scene at that time, well under a cross-fade's error.",
			},
			[[drawnAt(size, 0, (x, y) => small.shade(x, y, 0.5)), { maxMean: 0.01 }]],
		),
	);

	const large = { width: 192, height: 132 };
	const canvas = { width: 64, height: 44 };
	fixtures.push(
		textFixture(
			"interpolate-blocks-half",
			BLOCKS_TEXT.replace(
				"motion_from = blocks",
				"motion_from = blocks, motion_resolution = half",
			),
			small.images,
			{
				...expect,
				description:
					"Interpolate Frames halfway, with Block Motion at half the resolution, of a box moving (10, 4) pixels over a still background: rougher at its edges than at full resolution.",
			},
			[[drawnAt(size, 0, (x, y) => small.shade(x, y, 0.5)), { maxMean: 0.018 }]],
		),
	);

	const scaled = boxScene(large, [10, 4], [0, 0]);
	fixtures.push(
		textFixture(
			"interpolate-scaled",
			BLOCKS_TEXT,
			scaled.images,
			{
				...expect,
				size: canvas,
				description:
					"Interpolate Frames of frames three times the canvas's size: the scene at the frames' scale.",
			},
			[[drawnAt(canvas, 0, (x, y) => scaled.shade(x, y, 0.5), 3), { maxMean: 0.014 }]],
		),
	);
	return fixtures;
}

// Times of the groups built on Block Motion

/** `source` drawn at 1080p from natural images a small shift apart, timed. */
function motionTimingFixture(
	name: string,
	what: string,
	source: string,
	ids: ("previous" | "current")[],
): Fixture {
	const size = { width: 1920, height: 1080 };
	const images = ids.map((id) => {
		const [dx, dy] = id === "current" ? [2, 1.2] : [0, 0];
		return linearImage(id, size, (x, y) => {
			const value = srgbToLinear(Math.min(Math.max(natural(x - dx, y - dy), 0), 1));
			return [value, value, value];
		});
	});
	return textFixture(name, source, images, {
		description: `${what}'s time at 1920 by 1080, measured and not checked.`,
		size,
		format: FORMAT,
		backends: COMPUTE_BACKENDS,
		checks: [],
		timed: true,
	});
}

function motionTimingFixtures(): Fixture[] {
	return [
		motionTimingFixture(
			"interpolate-time-1080p",
			"Interpolate Frames with Block Motion",
			BLOCKS_TEXT,
			["previous", "current"],
		),
		motionTimingFixture(
			"stabilize-time-1080p",
			"Stabilize",
			`group test-stabilize-time {
  in current: texture
  let made = stabilize(current)
  out result = made.color
}`,
			["current"],
		),
	];
}

// Blur

/** The blur groups by the name a fixture calls them with. */
const BLUR_GROUPS = {
	gaussian: "gaussian_blur",
	box: "box_blur_once",
	variable: "variable_blur",
} as const;

type Rect = { x: number; y: number; width: number; height: number };

/** Noise drawn by a Custom WGSL node, which the timed blurs read: the fixtures hold no image. */
const BLUR_PATTERN = `let n = fract(sin(dot(uv, vec2f(12.9898, 78.233))) * 43758.5453);
color = vec4f(n, fract(7.0 * n), fract(13.0 * n), 1.0);`;

/** The content the blur pictures blur, drawn by a Custom WGSL node: HDR colour, its alpha clear, then nearly clear, then transparent at the left. */
const BLUR_CONTENT = `let alpha = clamp(4.0 * uv.x - 0.5, 0.0, 1.0) * select(1.0, 0.04, uv.y > 0.75);
let red = 3.0 * uv.x;
let green = 0.5 + 0.5 * sin(18.0 * uv.y);
let blue = select(0.1, 2.0, fract(7.0 * (uv.x + uv.y)) < 0.5);
color = vec4f(red, green, blue, alpha);`;

/** HDR colour: ordinary values on the left, 5000 at full alpha on the right. */
const BLUR_CONTENT_HDR = `let hot = select(0.0, 1.0, uv.x > 0.5);
color = vec4f(mix(0.25 + 0.5 * uv.y, 5000.0, hot), 0.5, 0.75, 1.0);`;

/**
 * A blur's graph: the `call` of the blur group on `content` (a Custom WGSL colour of `uv`,
 * drawn into a render texture the group reads). Premultiplied at the end when asked, so a
 * picture's colour is checked where its alpha is tiny too.
 */
function blurModel(
	name: string,
	call: string,
	content: string,
	premultiplied: boolean,
	prelude = "",
): Fixture["model"] {
	const source = `group test-blur {\n  in image: texture\n${prelude}  let made = ${call}\n  out result = made.texture\n}`;
	return blurModelOf(name, source, content, premultiplied);
}

/** The graph of `blurModel` for group text `source`, whose last group is the test group. */
function blurModelOf(
	name: string,
	source: string,
	content: string,
	premultiplied: boolean,
): Fixture["model"] {
	const built = buildGroupText(source, []);
	if (!built.ok) {
		throw new Error(`${name}: ${built.errors.map((e) => JSON.stringify(e)).join("\n")}`);
	}
	const test = built.entries.at(-1);
	if (!test) throw new Error(`${name} has no group`);
	const handle = (side: "inputs" | "outputs", key: string) => {
		const found = test.definition[side].find((h) => h.key === key);
		if (!found) throw new Error(`${name}: the group has no ${key}`);
		return found.id;
	};
	const last: [string, string, string, string] = premultiplied
		? ["test", handle("outputs", "result"), "premultiply", "source"]
		: ["test", handle("outputs", "result"), "out", "color"];
	const wires: [string, string, string, string][] = [
		["uv", "uv", "content", "uv"],
		["content", "color", "drawn", "item"],
		["drawn", "item", "test", handle("inputs", "image")],
		last,
		...(premultiplied
			? [["premultiply", "color", "out", "color"] as [string, string, string, string]]
			: []),
	];
	return graph(
		[
			{ id: "uv", type: "uv" },
			{
				id: "content",
				type: "custom-wgsl",
				data: {
					code: content,
					sockets: {
						inputs: [{ id: "uv", label: "uv", type: "vec2f" as const }],
						outputs: [{ id: "color", label: "color", type: "vec4f" as const }],
					},
				},
			},
			{ id: "drawn", type: "render-texture", data: renderItem("rgba16float") },
			{ id: "test", type: "node-group", group: test.id },
			...(premultiplied
				? [
						{
							id: "premultiply",
							type: "custom-wgsl",
							data: {
								code: "color = vec4f(source.rgb * source.a, source.a);",
								sockets: {
									inputs: [
										{ id: "source", label: "source", type: "vec4f" as const },
									],
									outputs: [
										{ id: "color", label: "color", type: "vec4f" as const },
									],
								},
							},
						},
					]
				: []),
		],
		wires,
		[],
		JSON.parse(
			JSON.stringify(
				Object.fromEntries(built.entries.map((entry) => [entry.id, entry.definition])),
			),
		) as GraphProject["definitions"],
	);
}

/** A blur drawn at 1080p and timed: a blur's whole call at `radius` of the height, on noise, at `quality` when a Gaussian has one. */
function blurTimingFixture(
	kernel: keyof typeof BLUR_GROUPS,
	radius: number,
	quality?: "auto" | "exact",
): Fixture {
	const size = { width: 1920, height: 1080 };
	const name = `blur-time-1080p-${kernel}-${String(radius)}${quality === "auto" ? "-auto" : ""}`;
	const args = quality ? `, quality = ${quality}` : "";
	return {
		name,
		model: blurModel(
			name,
			`${BLUR_GROUPS[kernel]}(image, radius = ${lit(radius)}${args})`,
			BLUR_PATTERN,
			false,
		),
		expect: {
			description: `A ${kernel} blur of a 1920 by 1080 pattern of noise, radius ${String(radius)} of its height${quality ? `, ${quality} quality` : ""}, measured and not checked.`,
			size,
			format: FORMAT,
			checks: [],
			timed: true,
		},
	};
}

/**
 * A blur's picture: its `call` of the blur group on the content, premultiplied, drawn at `size`,
 * checked against the expected images of each region `regions` gives (premultiplied, as
 * recorded). Colour above 1 is HDR: a channel may differ by `relativeError` of its value, where
 * that exceeds the absolute error.
 */
function blurPicture(
	name: string,
	call: string,
	size: Size,
	regions: Rect[],
	description: string,
	content = BLUR_CONTENT,
	relativeError = 1 / 255,
	prelude = "",
): Fixture {
	const checks = regions.map((region, i) => ({
		kind: "image" as const,
		file: regions.length === 1 ? "expected.rgba32f" : `expected-${String(i)}.rgba32f`,
		region,
		// One 8-bit step of the picture's values, as the browser reads them back.
		maxError: 1 / 255,
		relativeError,
	}));
	return {
		name,
		model: blurModel(name, call, content, true, prelude),
		expect: { description, size, format: FORMAT, checks },
	};
}

/**
 * Per-pixel radii, as group text of the picture's uv: the radius a blur takes per pixel, in
 * Variable Blur and in Gaussian Blur with Separable off alike.
 */
const RADIUS_MAPS = {
	disc: "0.1 * step(0.3, length(uv() - vec2f(0.5, 0.5)))",
	wide: "0.2 * step(0.3, length(uv() - vec2f(0.5, 0.5)))",
	ramp: "0.3 * uv().x",
	edges: "0.1 + 0.2 * uv().x",
	// One pixel, at 20 and 10 of 96 by 64, is NaN; the zero map has 0 there.
	nan: "select(0.1, sqrt(-1.0 + 0.0 * uv().x), max(abs(uv().x * 96.0 - 20.5), abs(uv().y * 64.0 - 10.5)) < 0.25)",
	zero: "select(0.1, 0.0, max(abs(uv().x * 96.0 - 20.5), abs(uv().y * 64.0 - 10.5)) < 0.25)",
} as const;

function blurFixtures(): Fixture[] {
	const small = { width: 96, height: 64 };
	const whole = (size: Size): Rect => ({ x: 0, y: 0, ...size });
	const large = { width: 256, height: 256 };
	return [
		blurTimingFixture("gaussian", 0.01, "exact"),
		blurTimingFixture("gaussian", 0.1, "exact"),
		blurTimingFixture("gaussian", 0.1, "auto"),
		blurTimingFixture("box", 0.01),
		blurTimingFixture("box", 0.1),
		blurTimingFixture("box", 0.3),
		blurTimingFixture("variable", 0.01),
		blurTimingFixture("variable", 0.1),
		// A variable blur of a uniform radius: the Gaussian Blur's picture (separable, at Exact quality),
		// within a step.
		blurPicture(
			"blur-variable-uniform",
			"variable_blur(image, radius = 0.1, edges = clamp)",
			small,
			[whole(small)],
			"A variable blur of a uniform radius of 0.1 of the height, clamp at the edges, of the gradient picture: the Gaussian Blur's picture, within a step.",
		),
		// A radius over 64 pixels of the canvas (0.3 of 256 is 77): the auto blur, checked against
		// the exact blur's picture of the same content.
		...(["clamp", "transparent"] as const).map((edges) =>
			blurPicture(
				`blur-picture-auto-${edges}`,
				`gaussian_blur(image, radius = 0.3, edges = ${edges}, quality = auto)`,
				large,
				[whole(large)],
				`A Gaussian blur of 0.3 of the height at auto quality with ${edges} edges, of the colour the exact blur gives.`,
			),
		),
		// An input of another size than the canvas: a 160 by 120 copy of the content, blurred at auto.
		blurPicture(
			"blur-picture-auto-resized",
			"gaussian_blur(small.colour, radius = 0.3, edges = clamp, quality = auto)",
			large,
			[whole(large)],
			"A Gaussian blur of 0.3 of the height at auto quality, of an input 160 by 120 texels drawn over the canvas.",
			BLUR_CONTENT,
			1 / 255,
			"  let small = render @size(px(160, 120)) {\n    @format(rgba16float) out colour: vec4f = sample_texture(image, uv(), linear, clamp, 0).color\n  }\n",
		),
		...(["clamp", "repeat", "mirror", "transparent"] as const).map((edges) =>
			blurPicture(
				`blur-picture-gaussian-${edges}`,
				`gaussian_blur(image, radius = 0.1, edges = ${edges}, quality = exact)`,
				small,
				[whole(small)],
				`A Gaussian blur of 0.1 of the height at exact quality, ${edges} at the edges, of colour whose alpha falls from clear at the left to nearly clear at the top.`,
			),
		),
		blurPicture(
			"blur-picture-box-transparent",
			"box_blur_once(image, radius = 0.1, edges = transparent)",
			small,
			[whole(small)],
			"A box blur of 0.1 of the height with transparent edges, of the same colour.",
		),
		blurPicture(
			"blur-picture-gaussian-hdr",
			"gaussian_blur(image, radius = 0.05, edges = clamp, quality = exact)",
			small,
			[whole(small)],
			"A Gaussian blur of 0.05 of the height at exact quality, of colour up to 5000 at full alpha beside ordinary values: within 1/255 of each value, relative above it.",
			BLUR_CONTENT_HDR,
		),
		...variablePictures(small),
		...boxRunsFixtures(small),
	];
}

/**
 * A box blur of one-pixel taps along an axis, as a premultiplied colour: the truth the box blur
 * made of runs is compared with. Each tap is a texture read at a whole pixel, weighted by how much
 * of the radius it is.
 */
const PLAIN_BOX = `group plain-box-1d {
  in texture: texture
  in direction: vec2f
  in radius: f32
  in edges: enum { clamp, repeat, mirror, transparent }
  in premultiplied: bool
  let reach = ceil(radius)
  frame "Taps" "One read per pixel, weighted." {
    repeat reach * 2 + 1 as i {
      state sum: vec4f = vec4f(0)
      state total: f32 = 0
      let k = f32(i) - reach
      let weight = clamp(radius + 1 - abs(k), 0, 1)
      let texel = sample_texture(texture, uv() + direction * k, linear, edges, 0).color
      let tap = match premultiplied { off => vec4f(texel.x * texel.w, texel.y * texel.w, texel.z * texel.w, texel.w), on => texel }
      sum = sum + tap * weight
      total = total + weight
    }
  }
  out color: vec4f = sum / total
}
`;

/**
 * Content with hard edges and alpha from clear to half: a stripe, a checker and a slope of alpha.
 * Half floats hold values under a half to within 2^-12, which a quarter of a step of 8 bits is
 * three times as large as.
 */
const BOX_CONTENT = `let alpha = 0.5 * clamp(3.0 * uv.x - 0.25, 0.0, 1.0) * select(1.0, 0.1, uv.y > 0.7);
let stripe = select(0.05, 0.95, fract(7.0 * (uv.x + uv.y)) < 0.5);
let checker = select(0.0, 1.0, (floor(uv.x * 6.0) + floor(uv.y * 4.0)) % 2.0 < 1.0);
color = vec4f(uv.x, stripe, checker, alpha);`;

/**
 * Box Blur against one-pixel taps, `iterations` times where it has them, over `radii` of the
 * canvas' height (each a number or a vec2f): the largest difference of the premultiplied colours
 * must stay under a quarter of a step of 8 bits, whatever the radius.
 */
function boxRunsFixture(
	name: string,
	edges: "clamp" | "repeat" | "mirror" | "transparent",
	radii: string[],
	size: Size,
	description: string,
	iterations = 1,
): Fixture {
	const lines: string[] = [];
	const names: string[] = [];
	radii.forEach((radius, i) => {
		const r = `radius${String(i)}`;
		lines.push(`  let ${r} = vec2f(1) * ${radius} * resolution().y`);
		// The truth is kept at 32 bits between its passes: what the blur's 16 bits lose is its own.
		let source = "image";
		let blurred = "image";
		for (let pass = 0; pass < iterations; pass++) {
			const a = `across${String(i)}_${String(pass)}`;
			const d = `down${String(i)}_${String(pass)}`;
			lines.push(
				`  let ${a} = render { @format(rgba32float) out c: vec4f = plain_box_1d(${source}, vec2f(1 / resolution().x, 0), ${r}.x, ${edges}, ${pass === 0 ? "0" : "1"}).color }`,
				`  let ${d} = plain_box_1d(${a}.c, vec2f(0, 1 / resolution().y), ${r}.y, ${edges}, 1).color`,
			);
			// The next pass reads this one's picture, a texture again.
			if (pass + 1 < iterations) {
				lines.push(
					`  let ${d}_texture = render { @format(rgba32float) out c: vec4f = ${d} }`,
				);
				source = `${d}_texture.c`;
			}
			blurred = d;
		}
		const call =
			iterations === 1
				? `box_blur_once(image, radius = vec2f(1) * ${radius}, edges = ${edges})`
				: `box_blur(image, radius = vec2f(1) * ${radius}, edges = ${edges}, iterations = ${String(iterations)})`;
		lines.push(
			`  let made${String(i)} = ${call}`,
			`  let got${String(i)} = sample_texture(made${String(i)}.texture, uv(), closest, clamp, 0).color`,
			`  let diff${String(i)} = abs(vec4f(got${String(i)}.x * got${String(i)}.w, got${String(i)}.y * got${String(i)}.w, got${String(i)}.z * got${String(i)}.w, got${String(i)}.w) - ${blurred})`,
		);
		names.push(`diff${String(i)}`);
	});
	const largest = names.reduce((a, b) => `max(${a}, ${b})`);
	const source = `${PLAIN_BOX}\ngroup test-blur {\n  in image: texture\n${lines.join("\n")}\n  out result = ${largest}\n}`;
	const zero = new Expected({ x: 0, y: 0, ...size });
	zero.data.fill(0);
	return {
		name,
		model: blurModelOf(name, source, BOX_CONTENT, false),
		expect: {
			description,
			size,
			format: "rgba32float",
			checks: [
				{
					kind: "image",
					file: "expected.rgba32f",
					region: zero.region,
					maxError: 0.25 / 255,
				},
			],
		},
		files: new Map([["expected.rgba32f", new Uint8Array(zero.data.buffer)]]),
	};
}

/**
 * Box Blur made of runs against one-pixel taps: a whole, a fractional and a very large radius
 * (past the canvas' size) of every edge mode, with alpha, then radii per axis and iterations.
 */
function boxRunsFixtures(small: Size): Fixture[] {
	return [
		...(["clamp", "repeat", "mirror", "transparent"] as const).map((edges) =>
			boxRunsFixture(
				`blur-box-runs-${edges}`,
				edges,
				["1.0", "1.2", "3.0"],
				small,
				`Box Blur at radii of 1 (64 pixels), 1.2 (76.8) and 3 (192, past the canvas) of the height with ${edges} edges, against the box of one-pixel taps: within a quarter of a step of 8 bits.`,
			),
		),
		boxRunsFixture(
			"blur-box-runs-axes",
			"mirror",
			["vec2f(0.9, 0.2)", "vec2f(0.2, 0.9)"],
			small,
			"Box Blur at radii per axis (a run on one axis only, or on the other) with mirrored edges, against one-pixel taps.",
		),
		boxRunsFixture(
			"blur-box-runs-varying",
			"clamp",
			["(0.9 + 0.0 * uv().x)"],
			small,
			"Box Blur at 0.9 of the height written as a value that varies per pixel (though it doesn't), which a copy of runs can't be sized by: the box of taps, against one-pixel taps.",
		),
		boxRunsFixture(
			"blur-box-runs-iterations",
			"clamp",
			["0.8"],
			small,
			"Box Blur at 0.8 of the height, twice, against two boxes of one-pixel taps.",
			2,
		),
	];
}

/**
 * Variable Blur at per-pixel radii, against the Gaussian Blur with Separable off at the same
 * radii (its truth, drawn once and recorded as the expected images). The whole picture is
 * within `tolerance` of the truth.
 */
function variablePictures(small: Size): Fixture[] {
	const whole: Rect = { x: 0, y: 0, ...small };
	const picture = (
		name: string,
		map: keyof typeof RADIUS_MAPS,
		edges: "clamp" | "transparent",
		regions: Rect[],
		tolerance: number,
		description: string,
		call = `variable_blur(image, radius = radius_map, edges = ${edges})`,
	): Fixture => {
		const fixture = blurPicture(
			name,
			call,
			small,
			regions,
			description,
			BLUR_CONTENT,
			0,
			`  let radius_map = ${RADIUS_MAPS[map]}\n`,
		);
		const checks = fixture.expect.checks.map((check) => ({
			...check,
			maxError: tolerance,
			relativeError: 0,
		}));
		return { ...fixture, expect: { ...fixture.expect, checks } };
	};
	return [
		picture(
			"blur-variable-disc",
			"disc",
			"clamp",
			[whole],
			TOLERANCE.disc,
			"A variable blur of 0 inside a disc and 0.1 of the height outside it, clamp at the edges, of the gradient picture: within the tolerance of the Gaussian Blur with Separable off at each pixel's radius.",
		),
		picture(
			"blur-variable-disc-wide",
			"wide",
			"clamp",
			[whole],
			TOLERANCE.wide,
			"A variable blur of 0 inside a disc and 0.2 of the height outside it, clamp at the edges, of the gradient picture: the radii outside lie in the canvas' own range, from 8 to 16 pixels, within the tolerance of the Gaussian Blur with Separable off at each pixel's radius.",
		),
		picture(
			"blur-variable-ramp",
			"ramp",
			"clamp",
			[whole],
			TOLERANCE.ramp,
			"A variable blur of a radius rising from 0 to 0.3 of the height left to right, clamp at the edges, of the gradient picture: within the tolerance of the Gaussian Blur with Separable off at each pixel's radius.",
		),
		picture(
			"blur-variable-edges",
			"edges",
			"transparent",
			[whole],
			TOLERANCE.edges,
			"A variable blur of a radius rising from 0.1 to 0.3 of the height left to right, transparent at the edges, of the gradient picture: within the tolerance of the Gaussian Blur with Separable off at each pixel's radius.",
		),
		picture(
			"blur-variable-nan",
			"nan",
			"clamp",
			[whole],
			TOLERANCE.nan,
			"A variable blur of 0.1 of the height with one pixel's radius NaN: the picture with that pixel's radius 0, within the tolerance.",
			`variable_blur(image, radius = radius_map, edges = clamp)`,
		),
	];
}

/**
 * The tolerances, in 8-bit steps of the picture (measured natively, see `variablePictures`).
 */
const TOLERANCE = {
	disc: 0.6 / 255,
	// The 1D passes of a range from 8 to 16 pixels mix a radius of 0 with the range's, across the
	// disc's edge: 17.4 steps there on this picture, the largest error of the variable fixtures.
	wide: 17.5 / 255,
	ramp: 1.1 / 255,
	edges: 1.1 / 255,
	nan: 0.6 / 255,
} as const;

// Datamosh

/** How far the video's content moves each of its frames, in pixels, rows down. */
const MOSH_STEP = [4, 2] as const;

/**
 * The videos are drawn from a lattice of random sixteenths, `spacing` pixels apart and
 * interpolated between: values half floats hold exactly, so that moving them loses nothing,
 * however the GPU rounds.
 */
function lattice(x: number, y: number, spacing: number): number {
	const at = (cx: number, cy: number) =>
		Math.imul(Math.imul(cx, 374761393) + Math.imul(cy, 668265263), 1274126177) >>> 28;
	const [cx, cy] = [Math.floor(x / spacing), Math.floor(y / spacing)];
	const [fx, fy] = [x - cx * spacing, y - cy * spacing];
	const [gx, gy] = [spacing - fx, spacing - fy];
	const sum =
		at(cx, cy) * gx * gy +
		at(cx + 1, cy) * fx * gy +
		at(cx, cy + 1) * gx * fy +
		at(cx + 1, cy + 1) * fx * fy;
	return sum / (16 * spacing * spacing);
}

/** Added to pixel positions to keep them positive. */
const MOSH_ORIGIN = 1024;

/** The grey of the video's pixel (x, y), its content moved by (dx, dy) pixels. */
const moshValue = (x: number, y: number, dx = 0, dy = 0) =>
	lattice(x + MOSH_ORIGIN - dx, y + MOSH_ORIGIN - dy, 8);

/** The frame `call` gives of a video of `size` whose frames are each drawn `held` times. */
function moshText({ width, height }: Size, call: string, held = 1): string {
	const px = `px(${String(width)}, ${String(height)})`;
	const [dx, dy] = MOSH_STEP;
	const corner = (name: string, x: number, y: number) =>
		`  let ${name} = ((((cell.x + ${String(x)}u) * 374761393u + (cell.y + ${String(y)}u) * 668265263u) * 1274126177u) >> 28u)`;
	const pixel = (w: number, h: number) =>
		`vec2u(floor(vec2f(uv().x, 1.0 - uv().y) * vec2f(${String(w)}.0, ${String(h)}.0))) + ${String(MOSH_ORIGIN)}u`;
	return `group test-lattice {
  in x: u32
  in y: u32
  in spacing: u32
  let cell = vec2u(x / spacing, y / spacing)
  let fx = x % spacing
  let fy = y % spacing
  let gx = spacing - fx
  let gy = spacing - fy
${corner("a", 0, 0)}
${corner("b", 1, 0)}
${corner("c", 0, 1)}
${corner("d", 1, 1)}
  out value = f32(a * gx * gy + b * fx * gy + c * gx * fy + d * fx * fy) / f32(16u * spacing * spacing)
}
group test-datamosh {
  let n = time().frame / ${String(held)}u
  let at = ${pixel(width, height)}
  let moving = test_lattice(at.x - ${String(dx)}u * n, at.y - ${String(dy)}u * n, 8u)
  let still = test_lattice(at.x, at.y, 8u)
  let video = render @size(${px}) { @format(rgba32float) out color = vec4f(moving, moving, moving, 1) }
  let picture = render @size(${px}) { @format(rgba32float) out color = vec4f(still, still, still, 1) }
  let twice = ${pixel(width * 2, height * 2)}
  let moving_twice = test_lattice(twice.x - ${String(2 * dx)}u * n, twice.y - ${String(2 * dy)}u * n, 16u)
  let big = render @size(px(${String(width * 2)}, ${String(height * 2)})) { @format(rgba32float) out color = vec4f(moving_twice, moving_twice, moving_twice, 1) }
  let drift = render @size(${px}) { @format(rgba32float) out vectors = vec4f(${String(8 / width)}, 0, 0, 1) }
  out result = ${call}
}`;
}

function datamoshFixtures(): Fixture[] {
	const size = { width: 192, height: 128 };
	const margin = 28;
	const inner = { x: margin, y: margin, width: 136, height: 72 };
	const all = { x: 0, y: 0, ...size };
	const grey = (region: Expected["region"], value: (x: number, y: number) => number) => {
		const expected = new Expected(region);
		for (let y = region.y; y < region.y + region.height; y++) {
			for (let x = region.x; x < region.x + region.width; x++) {
				const v = value(x, y);
				expected.set(x, y, [v, v, v, 1]);
			}
		}
		return expected;
	};
	const moved = (frames: number) => (x: number, y: number) =>
		moshValue(x, y, MOSH_STEP[0] * frames, MOSH_STEP[1] * frames);
	const run = (count: number) => drawnAfter(Array.from({ length: count }, () => 1 / 60));
	const fixture = (
		name: string,
		description: string,
		call: string,
		frames: number,
		expected: Expected,
		maxError = 1e-6,
		{ of = size, canvas = of, held = 1 }: { of?: Size; canvas?: Size; held?: number } = {},
	) =>
		textFixture(
			name,
			moshText(of, call, held),
			[],
			{
				description,
				size: canvas,
				format: "rgba32float",
				frames: run(frames),
				backends: COMPUTE_BACKENDS,
				checks: [],
			},
			[[expected, { maxError }]],
		);

	// A canvas a third of the video: each of its pixels' centres is one of the video's.
	const large = { width: 192, height: 132 };
	const canvas = { width: 64, height: 44 };
	const scaled = new Expected({ x: 10, y: 10, width: 44, height: 24 });
	for (let y = 10; y < 34; y++) {
		for (let x = 10; x < 54; x++) {
			const v = moshValue(3 * x + 1, 3 * y + 1, MOSH_STEP[0] * 5, MOSH_STEP[1] * 5);
			scaled.set(x, y, [v, v, v, 1]);
		}
	}

	const first = new Expected({ x: 10, y: 10, width: 44, height: 24 });
	for (let y = 10; y < 34; y++) {
		for (let x = 10; x < 54; x++) {
			const v = moshValue(3 * x + 1, 3 * y + 1);
			first.set(x, y, [v, v, v, 1]);
		}
	}
	return [
		fixture(
			"datamosh-translate",
			"Datamosh of a video moving (4, -2) pixels a frame, without leak, over 6 frames: the first frame carried along the motion is the sixth, away from the edges.",
			"datamosh(video.color)",
			6,
			grey(inner, moved(5)),
			1e-6,
		),
		fixture(
			"datamosh-held",
			"Datamosh of a video at half the project's frame rate, over 12 frames: each of its frames' motion moves the picture once, so it stays the video's.",
			"datamosh(video.color)",
			12,
			grey(inner, moved(5)),
			1e-6,
			{ held: 2 },
		),
		fixture(
			"datamosh-video",
			"A still picture dragged by the motion of another video twice its size, over 6 frames: it moves five steps of that video's motion, in its own pixels.",
			"datamosh(picture.color, source = video, motion = big.color)",
			6,
			grey(inner, moved(5)),
			1e-6,
		),
		fixture(
			"datamosh-flow",
			"A still picture dragged by a given flow of 8 pixels over 3 frames: it is the picture 24 pixels to the right.",
			"datamosh(picture.color, source = flow, motion = drift.vectors)",
			3,
			grey({ x: 24, y: 0, width: 168, height: 128 }, (x, y) => moshValue(x, y, 24)),
		),
		fixture(
			"datamosh-leak",
			"Datamosh leaking a fifth of the new picture, without motion, on the second frame: four fifths of the first frame and a fifth of the second.",
			"datamosh(video.color, strength = 0.0, leak = 0.2)",
			2,
			grey(all, (x, y) => 0.8 * moved(0)(x, y) + 0.2 * moved(1)(x, y)),
			1e-3,
		),
		fixture(
			"datamosh-reset",
			"Datamosh being reset gives its input.",
			"datamosh(video.color, reset = true)",
			6,
			grey(all, moved(5)),
		),
		fixture(
			"datamosh-scaled",
			"Datamosh of a video three times the canvas's size: the picture is kept at the video's size.",
			"datamosh(video.color)",
			6,
			scaled,
			1e-6,
			{ of: large, canvas },
		),
	];
}

// Dithering, palettes and error diffusion

/** The nearest half float, which an image's linear values are held as. */
function half(value: number): number {
	if (value === 0) return 0;
	const step = 2 ** (Math.max(Math.floor(Math.log2(Math.abs(value))), -14) - 10);
	return Math.round(value / step) * step;
}

const loaded = (byte: number) => half(srgbToLinear(byte / 255));

type Rgb = [number, number, number];

/** An image of sRGB bytes, rows top first, opaque. */
function byteImage(id: string, size: Size, bytes: Rgb[]): Painted {
	return painted(id, size, (x, y) => {
		const [r, g, b] = bytes[y * size.width + x] ?? [0, 0, 0];
		return [r, g, b, 255];
	});
}

function randomBytes({ width, height }: Size, seed: number): Rgb[] {
	const random = randomNumbers(seed);
	const byte = () => Math.floor(random() * 256);
	return Array.from({ length: width * height }, (): Rgb => [byte(), byte(), byte()]);
}

/** Every pixel of a canvas of `size` as `value` gives it, alpha 1 where it gives three. */
function expectedImage({ width, height }: Size, value: (x: number, y: number) => number[]) {
	const image = new Expected({ x: 0, y: 0, width, height });
	for (let y = 0; y < height; y++) {
		for (let x = 0; x < width; x++) {
			const [r = 0, g = 0, b = 0, a = 1] = value(x, y);
			image.set(x, y, [r, g, b, a]);
		}
	}
	return image;
}

/** A group of the images `inputs`, drawing `result`; `at` is the pixel, rows down. */
function probeText(inputs: string[], body: string): string {
	return `group probe {
		${inputs.map((input) => `in ${input}: texture`).join("\n")}
		let at = vec2i(floor(vec2f(uv().x, 1 - uv().y) * resolution()))
		${body}
	}`;
}

function ditherFixture(
	name: string,
	description: string,
	size: Size,
	body: string,
	{
		images = [],
		backends,
		expected,
		pixels,
	}: {
		images?: Painted[];
		backends?: GpuFixture["backends"];
		expected?: [Expected, ImageLimits];
		pixels?: [tolerance: number, pixels: Pixel[]][];
	},
): Fixture {
	return textFixture(
		name,
		probeText(
			images.map(({ asset }) => asset.id),
			body,
		),
		images,
		{
			description,
			size,
			...(backends ? { backends } : {}),
			checks: (pixels ?? []).map(([abs, list]) => ({
				kind: "pixels" as const,
				tolerance: { abs, rel: 0 },
				pixels: list,
			})),
		},
		expected ? [expected] : [],
	);
}

/** A smooth picture with some grain, as group text that makes `image`; `gain` above 1 takes some values past white. */
const DITHER_PICTURE = (gain: number) => `  let image = render {
    @format(rgba16float) out color: vec4f = vec4f(${String(gain)} * vec3f(0.5 + 0.5 * sin(uv().x * 7 + uv().y * 3), 0.5 + 0.5 * cos(uv().y * 9 - uv().x * 2), uv().x * uv().y + 0.1 * fract(sin(dot(uv(), vec2f(12.9898, 78.233))) * 43758.5453)), 1)
  }`;

/** `side` squared random colours, as group text that makes `swatches`. */
const RANDOM_SWATCHES = (
	side: number,
) => `  let swatches = render @size(px(${String(side)}, ${String(side)})) {
    @format(rgba32float) out color: vec4f = vec4f(fract(sin(dot(uv(), vec2f(12.9898, 78.233))) * 43758.5453), fract(sin(dot(uv(), vec2f(39.346, 11.135))) * 24634.6345), fract(sin(dot(uv(), vec2f(73.156, 52.235))) * 31415.9265), 1)
  }`;

/**
 * Dithering at 1080p to 256 palette colours from a texture, in blocks of `pixel`, timed. A frame
 * measures every pass the palette needs, the lookup cube's included.
 */
function ditherTimingFixture(pixel: number): Fixture {
	return textFixture(
		`dither-time-1080p-palette-256-px${String(pixel)}`,
		`group probe {
${DITHER_PICTURE(1)}
${RANDOM_SWATCHES(16)}
  out result: vec4f = dithering(image.color, pixel_size = ${String(pixel)}, to = palette_colors, palette_from = from_texture, palette = swatches.color, texture_count = 256)
}`,
		[],
		{
			description: `Dithering a 1920 by 1080 picture to 256 palette colours in blocks of ${String(pixel)}, measured and not checked.`,
			size: { width: 1920, height: 1080 },
			format: FORMAT,
			checks: [],
			timed: true,
		},
	);
}

/**
 * The picture a fixture's check compares with: recorded by a draw of the GPU, kept as it was,
 * at one 8-bit step of tolerance.
 */
const RECORDED = (size: Size) => ({
	kind: "image" as const,
	file: "expected.rgba32f",
	region: { x: 0, y: 0, ...size },
	maxError: 1 / 255,
});

/** Dithering to a palette, a pixel block at a time, of `size` 80 by 45 (blocks cut at the edges). `swatches` is group text that makes the palette's texture, `count` colors of it; `common` is further settings. */
function ditherPaletteFixture(
	name: string,
	description: string,
	{
		pixel,
		count,
		swatches,
		space,
		common = "",
		gain = 1,
	}: {
		pixel: number;
		count: number;
		swatches: string;
		space: string;
		common?: string;
		gain?: number;
	},
): Fixture {
	const size = { width: 80, height: 45 };
	const from = `palette_from = from_texture, palette = swatches.color, texture_count = ${String(count)}${common ? `, ${common}` : ""}`;
	const source = `group probe {
${DITHER_PICTURE(gain)}
${swatches}
  let got = dithering(image.color, pixel_size = ${String(pixel)}, to = palette_colors, ${from}, distance_in = ${space})
  out result: vec4f = vec4f(got.xyz, 1)
}`;
	return textFixture(name, source, [], {
		description,
		size,
		format: FORMAT,
		checks: [RECORDED(size)],
	});
}

function ditherPaletteFixtures(): Fixture[] {
	// A cluster of colors close together, one past white, some clear, and one that repeats another:
	// many colors to a cell of the lookup cube, a color outside it, colors that aren't there.
	const odd = `  let slot = i32(floor(uv().x * 8)) + 8 * i32(floor((1 - uv().y) * 8))
  let grain = vec3f(fract(sin(f32(slot) * 12.9898) * 43758.5453), fract(sin(f32(slot) * 78.233) * 24634.6345), fract(sin(f32(slot) * 39.346) * 31415.9265))
  let swatches = render @size(px(8, 8)) {
    @format(rgba32float) out color: vec4f = vec4f(select(select(select(grain, vec3f(0.2, 0.5, 0.3) + 0.03 * grain, slot < 40), vec3f(3, 0.2, 0.1), slot == 5), vec3f(0.2, 0.5, 0.3), slot == 7), select(1.0, 0.0, slot % 11 == 0))
  }`;
	return [
		ditherPaletteFixture(
			"dither-palette-256",
			"Dithering to 256 colors in OKLab, a pixel a block.",
			{ pixel: 1, count: 256, swatches: RANDOM_SWATCHES(16), space: "oklab" },
		),
		ditherPaletteFixture(
			"dither-palette-blocks",
			"Dithering to 100 colors in sRGB, averaging values, blocks of 3.",
			{
				pixel: 3,
				count: 100,
				swatches: RANDOM_SWATCHES(10),
				space: "srgb",
				common: "average = values, pair_penalty = 0.5",
			},
		),
		ditherPaletteFixture(
			"dither-palette-odd",
			"Dithering a picture that goes past white to a palette with a cluster, a color past white, clear colors and a repeat, in HSV, blocks of 2.",
			{
				pixel: 2,
				count: 64,
				swatches: odd,
				space: "hsv",
				common: "weights = vec3f(2, 1, 0.5)",
				gain: 1.4,
			},
		),
	];
}

/** Palette in OKLch at 256 colors, by the nearest two (left half) and by offset (right half), at thresholds that change by the pixel. */
function paletteMethodsFixture(): Fixture {
	const size = { width: 80, height: 45 };
	const source = `group probe {
${DITHER_PICTURE(1)}
${RANDOM_SWATCHES(16)}
  let color = load_texel(image.color, vec2i(floor(vec2f(uv().x, 1 - uv().y) * resolution())), 0).xyz
  let threshold = fract(uv().x * 9 + uv().y * 5)
  let by_pair = palette(color, palette_from = from_texture, palette = swatches.color, texture_count = 256, space = oklch, weights = vec3f(1, 2, 1), method = between_two, spread = 0.7, threshold = threshold)
  let by_offset = palette(color, palette_from = from_texture, palette = swatches.color, texture_count = 256, space = oklch, weights = vec3f(1, 2, 1), method = offset, spread = 0.7, threshold = threshold)
  out result: vec4f = vec4f(select(by_pair.color, by_offset.color, uv().x >= 0.5), 1)
}`;
	return textFixture("palette-methods", source, [], {
		description:
			"Palette over 256 colors in OKLch at thresholds that change by the pixel: the left half by the nearest two colors, the right half by offset.",
		size,
		format: FORMAT,
		checks: [RECORDED(size)],
	});
}

function ditherTimingFixtures(): Fixture[] {
	return [
		ditherTimingFixture(1),
		ditherTimingFixture(2),
		ditherTimingFixture(8),
		...ditherPaletteFixtures(),
		paletteMethodsFixture(),
	];
}

function componentsFixtures(): Fixture[] {
	const size: Size = { width: 32, height: 32 };
	const steps = [0, 1, 2, 64, 128, 254, 255];
	const colours: Rgb[] = [
		...steps.flatMap((r) => steps.flatMap((g) => steps.map((b): Rgb => [r, g, b]))),
		...Array.from({ length: 256 }, (_, i): Rgb => [i, i, i]),
	];
	colours.push(...randomBytes({ width: 1024 - colours.length, height: 1 }, 1));
	return ["srgb", "linear_rgb", "hsv", "oklab", "oklch", "luma"].map((space) =>
		ditherFixture(
			`components-roundtrip-${space.replace("_", "-")}`,
			`Color to Components and back in ${space}: greys and the corners of the sRGB cube come back as they went in.`,
			size,
			`let color = load_texel(image, at, 0).xyz
			out result = vec4f(components_to_color(color_to_components(color, ${space}), ${space}) - color, 1)`,
			{
				images: [byteImage("image", size, colours)],
				expected: [expectedImage(size, () => [0, 0, 0]), { maxError: 0.0001 }],
			},
		),
	);
}

const GREYS = [0, 5, 32, 64, 100, 128, 180, 230, 254, 255];
const PATCH = 64;

/**
 * Grey patches dithered to black and white or a few levels, one per channel of
 * `dithered`, and how far each patch's mean is from its grey, drawn in the top row.
 */
function meanFixture(
	name: string,
	description: string,
	dithered: string[],
	tolerances: number[],
	{ backends, images = [] }: { backends?: GpuFixture["backends"]; images?: Painted[] } = {},
): Fixture {
	const size: Size = { width: PATCH * GREYS.length, height: PATCH };
	const image = byteImage(
		"image",
		size,
		Array.from({ length: size.width * size.height }, (_, i): Rgb => {
			const grey = GREYS[Math.floor((i % size.width) / PATCH)] ?? 0;
			return [grey, grey, grey];
		}),
	);
	const channels = [...dithered, "0.0", "0.0", "0.0"].slice(0, 4);
	return ditherFixture(
		name,
		description,
		size,
		`let dithered = render {
			@format(rgba32float) out c: vec4f = vec4f(${channels.join(", ")})
		}
		let side = select(0, ${String(PATCH)}, at.y == 0 && at.x < ${String(GREYS.length)})
		repeat side as row {
			state total: vec4f = vec4f(0)
			repeat side as column {
				state sum: vec4f = total
				sum += load_texel(dithered.c, vec2i(at.x * side + column, row), 0)
			}
			total = sum
		}
		let grey = load_texel(image, vec2i(at.x * ${String(PATCH)}, 0), 0).x
		out result = total / ${String(PATCH * PATCH)}.0 - vec4f(grey)`,
		{
			images: [image, ...images],
			...(backends ? { backends } : {}),
			pixels: tolerances.map((tolerance, channel) => [
				tolerance,
				GREYS.map((_, x): Pixel => {
					const rgba: Pixel["rgba"] = [null, null, null, null];
					rgba[channel] = 0;
					return { x, y: 0, rgba };
				}),
			]),
		},
	);
}

const BLUE_NOISE_BACKENDS = {
	webgl2: "The blue noise tile is filled by a compute pass, which WebGL 2 doesn't have.",
};

function patternFixtures(): Fixture[] {
	const eight: Size = { width: 8, height: 8 };
	const matrix = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
	const call = (pattern: string, levels = 2, extra = "") =>
		`dithering(image, pattern = ${pattern}, pixel_size = 1, levels = ${String(levels)}${extra}).x`;
	const tile: Size = { width: 64, height: 64 };
	return [
		ditherFixture(
			"dither-bayer-4",
			"Dither Pattern's 4 by 4 Bayer matrix, repeated, a pixel a cell.",
			eight,
			`out result = vec4f(dither_pattern(pattern = bayer_4, pixel_size = 1).threshold, 1)`,
			{
				expected: [
					expectedImage(eight, (x, y) => {
						const value = ((matrix[(y % 4) * 4 + (x % 4)] ?? 0) + 0.5) / 16;
						return [value, value, value];
					}),
					{ maxError: 0.000001 },
				],
			},
		),
		meanFixture(
			"dither-blue-noise-mean",
			"Grey patches dithered with blue noise to 2 and 3 levels average to their light.",
			[call("blue_noise"), call("blue_noise", 3)],
			[0.0005, 0.0005],
			{ backends: BLUE_NOISE_BACKENDS },
		),
		meanFixture(
			"dither-pattern-mean",
			"Grey patches dithered with halftone dots, lines, white noise and gradient noise to black and white average to their light.",
			["halftone_dots", "lines", "white_noise", "gradient_noise"].map((p) => call(p)),
			[0.015, 0.024, 0.015, 0.003],
		),
		meanFixture(
			"dither-shapes-mean",
			"Grey patches dithered to black and white with diamonds, hearts, stars and scales, at 17 degrees and a period of 8, average to their light.",
			["diamonds", "hearts", "stars", "scales"].map((p) =>
				call(p, 2, ", rotation = 17.0, period = 8.0"),
			),
			[0.005, 0.009, 0.009, 0.007],
		),
		meanFixture(
			"dither-blend-mean",
			"Grey patches dithered to black and white with two patterns mixed evenly average to their light: Bayer 8 and blue noise, halftone dots and white noise, diamonds at 17 degrees and gradient noise, Bayer 4 twice.",
			[
				call("bayer_8", 2, ", second_pattern = blue_noise, mix = 0.5"),
				call("halftone_dots", 2, ", second_pattern = white_noise, mix = 0.5"),
				call(
					"diamonds",
					2,
					", rotation = 17.0, second_pattern = gradient_noise, mix = 0.5",
				),
				call("bayer_4", 2, ", second_pattern = bayer_4, mix = 0.5"),
			],
			[0.007, 0.016, 0.019, 0.031],
			{ backends: BLUE_NOISE_BACKENDS },
		),
		meanFixture(
			"dither-mix-mask-mean",
			"Grey patches dithered with Bayer 4 mixed with blue noise by a left-to-right ramp average to their light.",
			[call("bayer_4", 2, ", second_pattern = blue_noise, mix_from = mask, mix_mask = ramp")],
			[0.006],
			{
				backends: BLUE_NOISE_BACKENDS,
				images: [
					painted("ramp", { width: PATCH * GREYS.length, height: PATCH }, (x) => {
						const shade = Math.round((255 * x) / (PATCH * GREYS.length - 1));
						return [shade, shade, shade, 255];
					}),
				],
			},
		),
		meanFixture(
			"dither-even-tones-mean",
			"Grey patches dithered to black and white with squares, plus signs, weave and bricks, each with Even Tones at a period of 8, average to their light.",
			["squares", "plus_signs", "weave", "bricks"].map((p) =>
				call(p, 2, ", period = 8.0, even_tones = true"),
			),
			[0.004, 0.004, 0.005, 0.004],
		),
		ditherFixture(
			"dither-pattern-symmetric",
			"Dither Pattern's squares at a period of 8, a pixel a cell: the thresholds rise from the centre in square rings.",
			eight,
			`out result = vec4f(dither_pattern(pattern = squares, period = 8.0, pixel_size = 1).threshold, 1)`,
			{
				expected: [
					expectedImage(eight, (x, y) => {
						const value = (Math.max(Math.abs(x - 3.5), Math.abs(y - 3.5)) / 4) ** 2;
						return [value, value, value];
					}),
					{ maxError: 0.000001 },
				],
			},
		),
		ditherFixture(
			"blue-noise-tile",
			"The blue noise tile holds each of its 4096 values once: every pixel counts the texels of one.",
			tile,
			`let tile = blue_noise_tile()
			let rank = f32(at.y * 64 + at.x)
			repeat 64 as row {
				state count: f32 = 0.0
				repeat 64 as column {
					state found: f32 = count
					let value = load_texel(tile, vec2i(column, row), 0).x * 4096.0 - 0.5
					found += select(0.0, 1.0, abs(value - rank) < 0.01)
				}
				count = found
			}
			out result = vec4f(count, 0, 0, 1)`,
			{
				backends: BLUE_NOISE_BACKENDS,
				expected: [expectedImage(tile, () => [1, 0, 0]), { maxError: 0 }],
			},
		),
	];
}

/** The image sampled at the canvas' size, linear and clamped, then meaned over each block. */
function blockMeans(image: Rgb[], from: Size, canvas: Size, block: number) {
	const texel = (x: number, y: number) => {
		const clamp = (v: number, size: number) => Math.min(Math.max(v, 0), size - 1);
		return (image[clamp(y, from.height) * from.width + clamp(x, from.width)] ?? []).map(loaded);
	};
	const sample = (x: number, y: number) => {
		const u = ((x + 0.5) / canvas.width) * from.width - 0.5;
		const v = ((y + 0.5) / canvas.height) * from.height - 0.5;
		const [left, top] = [Math.floor(u), Math.floor(v)];
		const [fx, fy] = [u - left, v - top];
		const corners = [
			[texel(left, top), (1 - fx) * (1 - fy)],
			[texel(left + 1, top), fx * (1 - fy)],
			[texel(left, top + 1), (1 - fx) * fy],
			[texel(left + 1, top + 1), fx * fy],
		] as const;
		return [0, 1, 2].map((k) => corners.reduce((sum, [c, w]) => sum + (c[k] ?? 0) * w, 0));
	};
	return (x: number, y: number) => {
		const [left, top] = [x - (x % block), y - (y % block)];
		const sum = [0, 0, 0];
		let count = 0;
		for (let py = top; py < Math.min(top + block, canvas.height); py++) {
			for (let px = left; px < Math.min(left + block, canvas.width); px++) {
				sample(px, py).forEach((c, k) => (sum[k] = (sum[k] ?? 0) + c));
				count++;
			}
		}
		return sum.map((c) => c / count);
	};
}

const gradientBytes = ({ width, height }: Size): Rgb[] =>
	Array.from({ length: width * height }, (_, i): Rgb => {
		const [x, y] = [i % width, Math.floor(i / width)];
		return [
			Math.round((x / (width - 1)) * 255),
			Math.round((y / (height - 1)) * 255),
			Math.round(((x + y) / (width + height - 2)) * 160) + 40,
		];
	});

function oklab([r, g, b]: number[]): Rgb {
	const cube = (x: number, y: number, z: number) =>
		Math.cbrt(x * (r ?? 0) + y * (g ?? 0) + z * (b ?? 0));
	const l = cube(0.4122214708, 0.5363325363, 0.0514459929);
	const m = cube(0.2119034982, 0.6806995451, 0.1073969566);
	const s = cube(0.0883024619, 0.2817188376, 0.6299787005);
	return [
		0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
		1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
		0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
	];
}

/** The index of the palette's colour nearest in OKLab, unless another is within `margin`. */
function nearestIn(palette: number[][], margin: number) {
	const labs = palette.map(oklab);
	return (colour: number[]): number | undefined => {
		const lab = oklab(colour);
		const apart = labs.map((p) => Math.hypot(p[0] - lab[0], p[1] - lab[1], p[2] - lab[2]));
		const best = Math.min(...apart);
		const near = apart.filter((d) => d - best <= margin);
		return near.length === 1 ? apart.indexOf(best) : undefined;
	};
}

/** The default palette of the palette inputs, linear. */
const DEFAULT_PALETTE: Rgb[] = [
	[0.0048, 0.0395, 0.0048],
	[0.0296, 0.1221, 0.0296],
	[0.2582, 0.4125, 0.0048],
	[0.3278, 0.5029, 0.0048],
];

const UNCOMPARED = [NaN, NaN, NaN, NaN];

function resampledFixtures(): Fixture[] {
	const canvas: Size = { width: 40, height: 23 };
	const from: Size = { width: 27, height: 17 };
	const bytes = gradientBytes(from);
	const image = byteImage("image", from, bytes);
	const means = blockMeans(bytes, from, canvas, 3);
	const nearest = nearestIn(DEFAULT_PALETTE, 0.01);
	return [
		ditherFixture(
			"dither-resampled-blocks",
			"Dithering to 256 levels an image of another size than the canvas, in blocks of 3 that don't divide it: each block holds its mean light, in sRGB values.",
			canvas,
			`out result = vec4f(srgb_encode(dithering(image, pixel_size = 3, levels = 256, strength = 0).xyz), 1)`,
			{
				images: [image],
				expected: [
					expectedImage(canvas, (x, y) => means(x, y).map(linearToSrgb)),
					{ maxError: 1.5 / 255 },
				],
			},
		),
		ditherFixture(
			"dither-resampled-palette",
			"Dithering to the default palette, at no strength, an image of another size than the canvas in blocks of 3: each block takes the colour nearest its mean.",
			canvas,
			`out result = dithering(image, pixel_size = 3, to = palette_colors, strength = 0)`,
			{
				images: [image],
				expected: [
					expectedImage(canvas, (x, y) => {
						const index = nearest(means(x, y));
						return index === undefined ? UNCOMPARED : (DEFAULT_PALETTE[index] ?? []);
					}),
					{ maxError: 0.001 },
				],
			},
		),
		ditherFixture(
			"palette-resampled",
			"Palette over an image of another size than the canvas: each pixel takes the default palette's colour nearest its own.",
			canvas,
			`out result = vec4f(palette(sample_texture(image, uv(), linear, clamp, 0).color.xyz).color, 1)`,
			{
				images: [image],
				expected: [
					expectedImage(canvas, (x, y) => {
						const index = nearest(blockMeans(bytes, from, canvas, 1)(x, y));
						return index === undefined ? UNCOMPARED : (DEFAULT_PALETTE[index] ?? []);
					}),
					{ maxError: 0.001 },
				],
			},
		),
	];
}

function blockFixtures(): Fixture[] {
	const size: Size = { width: 37, height: 23 };
	const bytes = randomBytes(size, 3);
	const image = byteImage("image", size, bytes);
	const means = blockMeans(bytes, size, size, 5);
	return [
		ditherFixture(
			"dither-blocks",
			"Blocks of 5 pixels, cut at the right and bottom, each hold their mean light.",
			size,
			`out result = vec4f(srgb_encode(dithering(image, pixel_size = 5, levels = 256, strength = 0).xyz), 1)`,
			{
				images: [image],
				expected: [
					expectedImage(size, (x, y) => means(x, y).map(linearToSrgb)),
					{ maxError: 1.1 / 255 },
				],
			},
		),
		ditherFixture(
			"dither-levels-256",
			"256 levels of sRGB values a pixel at a time leave an 8 bit image as it is.",
			size,
			`out result = vec4f(srgb_encode(dithering(image, pixel_size = 1, levels = 256).xyz), 1)`,
			{
				images: [image],
				expected: [
					expectedImage(size, (x, y) =>
						(bytes[y * size.width + x] ?? []).map((b) => b / 255),
					),
					{ maxError: 2 / 255 },
				],
			},
		),
	];
}

function paletteFixtures(): Fixture[] {
	const size: Size = { width: 64, height: 24 };
	const swatchSize: Size = { width: 64, height: 5 };
	// 256ths, which every texture holds exactly: a last bit of difference between two
	// decoders of an image would move the near ties.
	const channels = [
		[29, 3, 256],
		[67, 101, 251],
		[113, 17, 241],
	] as const;
	const swatchChannels = [
		[37, 11, 257],
		[91, 53, 251],
		[53, 7, 241],
	] as const;
	const numbered = (of: typeof channels | typeof swatchChannels, i: number) =>
		of.map(([step, from, period]) => ((i * step + from) % period) / 256);
	const numberedText = (of: typeof channels | typeof swatchChannels, i: string) =>
		`vec3f(${of.map(([step, from, period]) => `f32((${i} * ${String(step)} + ${String(from)}) % ${String(period)})`).join(", ")}) / 256.0`;
	const swatches = Array.from({ length: 300 }, (_, i) => numbered(swatchChannels, i));
	const small: Size = { width: 64, height: 16 };
	const pico: Rgb[] = [
		[0, 0, 0],
		[29, 43, 83],
		[126, 37, 83],
		[0, 135, 81],
		[171, 82, 54],
		[95, 87, 79],
		[194, 195, 199],
		[255, 241, 232],
		[255, 0, 77],
		[255, 163, 0],
		[255, 236, 39],
		[0, 228, 54],
		[41, 173, 255],
		[131, 118, 156],
		[255, 119, 168],
		[255, 204, 170],
	];
	const picoSize: Size = { width: 16, height: 1 };
	const offsetBytes = randomBytes(small, 1);
	const indices = (
		canvas: Size,
		colours: (x: number, y: number) => number[],
		palette: number[][],
		margin: number,
	) => {
		const nearest = nearestIn(palette, margin);
		return expectedImage(canvas, (x, y) => {
			const index = nearest(colours(x, y));
			return index === undefined ? UNCOMPARED : [index, 0, 0];
		});
	};
	const rampSize: Size = { width: 64, height: 4 };
	const greys = [0.1, 0.3, 0.5, 0.7, 0.9].map((v) => [v, v, v]);
	const ramp: Rgb[] = Array.from({ length: rampSize.width * rampSize.height }, (_, i): Rgb => {
		const grey = (i % rampSize.width) * 4;
		return [grey, grey, grey];
	});
	const nearestGrey = nearestIn(greys, 0.005);
	return [
		ditherFixture(
			"palette-nearest",
			"Palette finds the nearest in OKLab of 300 colours from a texture.",
			size,
			`let cell = vec2i(floor(vec2f(uv().x, 1 - uv().y) * vec2f(${String(swatchSize.width)}, ${String(swatchSize.height)})))
			let slot = cell.y * ${String(swatchSize.width)} + cell.x
			let swatches = render @size(px(${String(swatchSize.width)}, ${String(swatchSize.height)})) {
				@format(rgba32float) out color: vec4f = vec4f(${numberedText(swatchChannels, "slot")}, 1)
			}
			let pixel = at.y * ${String(size.width)} + at.x
			out result = vec4f(f32(palette(${numberedText(channels, "pixel")}, palette_from = from_texture, palette = swatches.color, texture_count = ${String(swatches.length)}).index), 0, 0, 1)`,
			{
				expected: [
					indices(
						size,
						(x, y) => numbered(channels, y * size.width + x),
						swatches,
						0.0002,
					),
					{ maxError: 0 },
				],
			},
		),
		ditherFixture(
			"palette-offset",
			"Palette's offset dithering finds the colour nearest the one the threshold moves it to.",
			small,
			`out result = vec4f(f32(palette(load_texel(image, at, 0).xyz, palette_from = from_texture, palette = swatches, method = offset, spread = 0.5, threshold = 0.9).index), 0, 0, 1)`,
			{
				images: [
					byteImage("image", small, offsetBytes),
					byteImage("swatches", picoSize, pico),
				],
				expected: [
					indices(
						small,
						(x, y) =>
							(offsetBytes[y * small.width + x] ?? []).map((b) =>
								srgbToLinear(linearToSrgb(loaded(b)) + 0.4 * 0.5),
							),
						pico.map((c) => c.map(loaded)),
						0.001,
					),
					{ maxError: 0 },
				],
			},
		),
		ditherFixture(
			"palette-color-ramp",
			"A Color Ramp rendered 5 texels wide as Palette's texture: each grey takes the nearest of the ramp's 5.",
			rampSize,
			`let ramp = render @size(px(5, 1)) {
				@format(rgba32float) out color: vec4f = vec4f(color_ramp(uv().x).xyz, 1)
			}
			out result = vec4f(palette(load_texel(image, at, 0).xyz, palette_from = from_texture, palette = ramp.color).color, 1)`,
			{
				images: [byteImage("image", rampSize, ramp)],
				expected: [
					expectedImage(rampSize, (x, y) => {
						const index = nearestGrey((ramp[y * rampSize.width + x] ?? []).map(loaded));
						return index === undefined ? UNCOMPARED : (greys[index] ?? []);
					}),
					{ maxError: 0.001 },
				],
			},
		),
	];
}

/** Each kernel's taps, right and down of the pixel, with their share of its error. */
const KERNELS: Record<string, [divisor: number, taps: Rgb[]]> = {
	floyd_steinberg: [
		16,
		[
			[1, 0, 7],
			[-1, 1, 3],
			[0, 1, 5],
			[1, 1, 1],
		],
	],
	atkinson: [
		8,
		[
			[1, 0, 1],
			[2, 0, 1],
			[-1, 1, 1],
			[0, 1, 1],
			[1, 1, 1],
			[0, 2, 1],
		],
	],
	jarvis: [
		48,
		[
			[1, 0, 7],
			[2, 0, 5],
			[-2, 1, 3],
			[-1, 1, 5],
			[0, 1, 7],
			[1, 1, 5],
			[2, 1, 3],
			[-2, 2, 1],
			[-1, 2, 3],
			[0, 2, 5],
			[1, 2, 3],
			[2, 2, 1],
		],
	],
	stucki: [
		42,
		[
			[1, 0, 8],
			[2, 0, 4],
			[-2, 1, 2],
			[-1, 1, 4],
			[0, 1, 8],
			[1, 1, 4],
			[2, 1, 2],
			[-2, 2, 1],
			[-1, 2, 2],
			[0, 2, 4],
			[1, 2, 2],
			[2, 2, 1],
		],
	],
	sierra: [
		32,
		[
			[1, 0, 5],
			[2, 0, 3],
			[-2, 1, 2],
			[-1, 1, 4],
			[0, 1, 5],
			[1, 1, 4],
			[2, 1, 2],
			[-1, 2, 2],
			[0, 2, 3],
			[1, 2, 2],
		],
	],
	sierra_lite: [
		4,
		[
			[1, 0, 2],
			[-1, 1, 1],
			[0, 1, 1],
		],
	],
};

/** Error diffusion of `values` to `levels`, a pixel after another in rows, in the GPU's precision. */
function diffused(values: number[], { width, height }: Size, kernel: string, levels: number) {
	const [divisor, taps] = KERNELS[kernel] ?? [1, []];
	const f = Math.fround;
	// A pixel gathers what those before it got wrong, summed in the order the taps are listed.
	const gather = taps.map(([x, y, w]) => [x, y, f(w / divisor)] as const);
	const errors = new Float32Array(width * height);
	const steps = levels - 1;
	return values.map((value, i) => {
		const [x, y] = [i % width, Math.floor(i / width)];
		let carried = 0;
		for (const [dx, dy, share] of gather) {
			const [from, above] = [x - dx, y - dy];
			if (from >= 0 && from < width && above >= 0) {
				carried = f(carried + f((errors[above * width + from] ?? 0) * share));
			}
		}
		const target = f(value + carried);
		const lower = Math.min(Math.max(Math.floor(f(target * steps)), 0), steps - 1);
		const [low, high] = [f(lower / steps), f((lower + 1) / steps)];
		const up = target > f(f(low + high) * 0.5);
		errors[i] = f(target - (up ? high : low));
		return up ? high : low;
	});
}

function diffusionFixture(
	name: string,
	kernel: string,
	size: Size,
	region: { x: number; y: number; width: number; height: number },
): Fixture {
	// A ramp with a fixed roughness, in 256ths, which every texture holds exactly: an
	// error diffusion turns the last bit of a decoded image into other pixels.
	const values = Array.from({ length: size.width * size.height }, (_, i) => {
		const [x, y] = [i % size.width, Math.floor(i / size.width)];
		const grey = Math.floor((x * 250) / size.width) + ((x * 7 + y * 13 + x * y * 3) % 13) - 6;
		return Math.min(Math.max(grey, 0), 255) / 256;
	});
	const [two, five] = [2, 5].map((levels) => diffused(values, size, kernel, levels));
	const expected = new Expected(region);
	for (let y = region.y; y < region.y + region.height; y++) {
		for (let x = region.x; x < region.x + region.width; x++) {
			const i = y * size.width + x;
			expected.set(x, y, [two?.[i] ?? NaN, five?.[i] ?? NaN, 0, 1]);
		}
	}
	const call = (levels: number) =>
		`error_diffusion(ramp.color, ${kernel}, pixel_size = 1, levels = ${String(levels)}, space = linear_rgb, average = values).x`;
	return ditherFixture(
		name,
		`Error Diffusion with the ${kernel.replace("_", " ")} kernel to 2 and 5 levels, ${String(size.width)} by ${String(size.height)}: every pixel as a pass over the rows in order would set it.`,
		size,
		`let grey = at.x * 250 / ${String(size.width)} + (at.x * 7 + at.y * 13 + at.x * at.y * 3) % 13 - 6
		let ramp = render {
			@format(rgba16float) out color: vec4f = vec4f(vec3f(f32(clamp(grey, 0, 255)) / 256.0), 1)
		}
		out result = vec4f(${call(2)}, ${call(5)}, 0, 1)`,
		{
			backends: {
				webgl2: "Error Diffusion is a compute pass, which WebGL 2 doesn't have.",
			},
			expected: [expected, { maxError: 0.001 }],
		},
	);
}

function diffusionFixtures(): Fixture[] {
	const whole = (size: Size) => ({ x: 0, y: 0, ...size });
	const wide: Size = { width: 97, height: 61 };
	const tall: Size = { width: 31, height: 97 };
	const names = (kernel: string) => `error-diffusion-${kernel.replace("_", "-")}`;
	return [
		...Object.keys(KERNELS).map((kernel) =>
			diffusionFixture(names(kernel), kernel, wide, whole(wide)),
		),
		...["floyd_steinberg", "jarvis"].map((kernel) =>
			diffusionFixture(`${names(kernel)}-tall`, kernel, tall, whole(tall)),
		),
		// Wide and high enough for over 256 rows to be under way at once: the last
		// corner depends on every pixel before it.
		diffusionFixture(
			"error-diffusion-wide",
			"floyd_steinberg",
			{ width: 790, height: 264 },
			{ x: 662, y: 200, width: 128, height: 64 },
		),
	];
}

// Writing

function writeFile(path: string, data: string | Uint8Array) {
	mkdirSync(dirname(path), { recursive: true });
	writeFileSync(path, data);
}

async function write({ name, model, expect, files = new Map() }: Fixture): Promise<void> {
	const dir = join(FIXTURES, name);
	// The checks a fixture doesn't compute its pictures for keep the ones they were recorded with.
	const recorded = readStored(join(dir, "expect.json"))?.checks ?? [];
	rmSync(dir, { recursive: true, force: true });
	const stored = {
		...expect,
		checks: expect.checks.map((check) =>
			storedCheck(name, check, expect.size, files, recorded),
		),
	};
	await parseGpuFixture(stored);
	writeFile(
		join(dir, "project.json"),
		`${JSON.stringify(JSON.parse(model.getProjectJson()), null, "\t")}\n`,
	);
	writeFile(join(dir, "expect.json"), `${JSON.stringify(stored, null, "\t")}\n`);
	for (const [file, bytes] of files) {
		if (file.startsWith("assets/images/")) writePicture(bytes);
		else if (!/^expected.*\.rgba32f$/.test(file)) writeFile(join(dir, file), bytes);
	}
}

/** An expect.json as it was written, or nothing when the fixture has none. */
function readStored(path: string): Partial<GpuFixture> | undefined {
	if (!existsSync(path)) return undefined;
	return JSON.parse(readFileSync(path, "utf8")) as Partial<GpuFixture>;
}

/**
 * A check as it's stored. An image check's picture is written under its hash, or is all zeros,
 * which is a zero check. A check with no picture built keeps the picture recorded for the same
 * region and frame.
 */
function storedCheck(
	name: string,
	check: BuiltCheck,
	size: Size,
	files: Map<string, Uint8Array>,
	recorded: readonly StoredCheck[],
): StoredCheck {
	if (check.kind !== "image") return check;
	const region = check.region ?? { x: 0, y: 0, ...size };
	const limits = { maxMean: check.maxMean, maxError: check.maxError };
	const bytes = files.get(check.file) ?? keptPicture(name, check, size, recorded);
	if (bytes === undefined) return { kind: "zero", frame: check.frame, region, ...limits };
	if (bytes.every((byte) => byte === 0)) {
		return { kind: "zero", frame: check.frame, region, ...limits };
	}
	return {
		kind: "image",
		frame: check.frame,
		hash: writeRecordedPicture(bytes),
		region: check.region,
		...limits,
		relativeError: check.relativeError,
	};
}

/**
 * The recorded picture of a check that builds none: the picture the stored check of the same
 * region and frame names, read back, or nothing when that check was all zeros.
 */
function keptPicture(
	name: string,
	check: Extract<BuiltCheck, { kind: "image" }>,
	size: Size,
	recorded: readonly StoredCheck[],
): Uint8Array | undefined {
	const key = (region: unknown, frame: unknown) => JSON.stringify([region, frame ?? null]);
	const region = check.region ?? { x: 0, y: 0, ...size };
	const match = recorded.find(
		(old) =>
			(old.kind === "image" || old.kind === "zero") &&
			key(old.region ?? { x: 0, y: 0, ...size }, old.frame) === key(region, check.frame),
	);
	if (match?.kind === "zero") return undefined;
	if (match?.kind !== "image") {
		throw new Error(`${name}: no recorded picture for the check of ${check.file}; record it`);
	}
	const path = join(RECORDED_PICTURES, `${match.hash}.rgba32f`);
	if (!existsSync(path)) throw new Error(`${name}: ${path} is missing`);
	return readFileSync(path);
}

function writePicture(bytes: Uint8Array) {
	writeFile(join(PICTURES, `${sha256(bytes)}.png`), bytes);
}

function writeRecordedPicture(bytes: Uint8Array): string {
	const hash = sha256(bytes);
	writeFile(join(RECORDED_PICTURES, `${hash}.rgba32f`), bytes);
	return hash;
}

/** Removes the pictures no fixture's project or image check names. */
function removeUnusedPictures() {
	const used = new Set<string>();
	const recorded = new Set<string>();
	for (const folder of readdirSync(FIXTURES)) {
		const path = join(FIXTURES, folder, "project.json");
		if (!existsSync(path)) continue;
		const project = JSON.parse(readFileSync(path, "utf8")) as GraphProject;
		for (const asset of project.assets ?? []) {
			if (asset.kind === "image") used.add(`${asset.hash}.png`);
		}
		for (const check of readStored(join(FIXTURES, folder, "expect.json"))?.checks ?? []) {
			if (check.kind === "image") recorded.add(`${check.hash}.rgba32f`);
		}
	}
	for (const file of readdirSync(PICTURES)) {
		if (!used.has(file)) rmSync(join(PICTURES, file));
	}
	for (const file of readdirSync(RECORDED_PICTURES)) {
		if (!recorded.has(file)) rmSync(join(RECORDED_PICTURES, file));
	}
}

// Artist groups

type Paint = (x: number, y: number) => [number, number, number, number];
type Painted = { asset: Asset; bytes: Uint8Array };

/** An image asset painted pixel by pixel, each channel 0 to 255. */
function painted(id: string, { width, height }: Size, paint: Paint): Painted {
	const rgba = new Uint8ClampedArray(width * height * 4);
	for (let y = 0; y < height; y++) {
		for (let x = 0; x < width; x++) rgba.set(paint(x, y), (y * width + x) * 4);
	}
	const bytes = encodePng(width, height, rgba);
	return { asset: imageAsset(id, { width, height }, bytes), bytes };
}

type Rgba = [number, number, number, number];
const WHITE: Rgba = [255, 255, 255, 255];
const BLACK: Rgba = [0, 0, 0, 255];
/** Expected colours as the render reads them back: 0 to 1. */
const ON: Rgba = [1, 1, 1, 1];
const OFF: Rgba = [0, 0, 0, 1];
/** A flat density, 0 or 1: sRGB's fixed points, so the values read back exactly. */
const DENSE =
	(value: number): Paint =>
	() => [value * 255, value * 255, value * 255, 255];

function rgbaPixel(x: number, y: number, rgba: number[]): Pixel {
	return { x, y, rgba: rgba as Rgba };
}

/**
 * Quadtree Pixelate over painted source and density images, with the group's
 * inputs by label. The source is 0 or 1 wherever a pixel's colour is checked, so
 * a mean of it is the fraction of white in the cells, whatever the transfer curve.
 */
function quadtreeFixture(
	name: string,
	size: Size,
	source: Paint,
	density: Paint,
	values: Record<string, number>,
	description: string,
	pixels: Pixel[],
): Fixture {
	const group = "std-quadtree-pixelate";
	const sourceImage = painted("source", size, source);
	const densityImage = painted("density", size, density);
	const model = graph(
		[
			{ id: "source", type: "image", data: { asset: "source" } },
			{ id: "density", type: "image", data: { asset: "density" } },
			{
				id: "pixelate",
				type: "node-group",
				group,
				data: {
					values: Object.fromEntries(
						Object.entries(values).map(([label, v]) => [
							socket(group, "inputs", label),
							v,
						]),
					),
				},
			},
		],
		[
			["source", "texture", "pixelate", socket(group, "inputs", "Source")],
			["density", "texture", "pixelate", socket(group, "inputs", "Density")],
			["pixelate", socket(group, "outputs", "Color"), "out", "color"],
		],
		[sourceImage.asset, densityImage.asset],
	);
	return {
		name,
		model,
		expect: {
			description,
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			checks: [{ kind: "pixels", tolerance: { abs: 0.002, rel: 0 }, pixels }],
		},
		files: new Map([
			["assets/images/source.png", sourceImage.bytes],
			["assets/images/density.png", densityImage.bytes],
		]),
	};
}

/** Vertical stripes four pixels wide: white in the first two of each four. */
const STRIPES: Paint = (x) => (x % 4 < 2 ? WHITE : BLACK);

function quadtreeFixtures(): Fixture[] {
	const square16: Size = { width: 16, height: 16 };
	const square8: Size = { width: 8, height: 8 };
	const density0 = DENSE(0);
	const density1 = DENSE(1);
	const sizes = {
		"Min Cell": 2,
		"Max Cell": 4,
		Threshold: 0.5,
		"Cell Color": 0,
		"Outline Width": 0,
	};
	return [
		quadtreeFixture(
			"quadtree-density-zero",
			square16,
			(x) => (x < 8 ? WHITE : BLACK),
			density0,
			sizes,
			"Density 0 keeps the largest cells: 4 px cells, each one colour, white on the left and black on the right.",
			[
				rgbaPixel(1, 1, ON),
				rgbaPixel(10, 1, OFF),
				rgbaPixel(3, 14, ON),
				rgbaPixel(12, 14, OFF),
			],
		),
		quadtreeFixture(
			"quadtree-density-one",
			square16,
			(x, y) => (((x >> 1) + (y >> 1)) % 2 === 0 ? WHITE : BLACK),
			density1,
			sizes,
			"Density 1 splits to the smallest cell everywhere: the 2 px checkerboard survives, where a 4 px cell would average it to grey.",
			[rgbaPixel(0, 0, ON), rgbaPixel(2, 0, OFF), rgbaPixel(0, 2, OFF), rgbaPixel(2, 2, ON)],
		),
		quadtreeFixture(
			"quadtree-split",
			square16,
			STRIPES,
			(x) => (x < 8 ? density0(x, 0) : density1(x, 0)),
			sizes,
			"Density 0 on the left keeps 4 px cells, grey where the stripes average to half. Density 1 on the right splits to 2 px cells, each one colour.",
			[rgbaPixel(1, 1, [0.5, 0.5, 0.5, 1]), rgbaPixel(9, 1, ON), rgbaPixel(14, 1, OFF)],
		),
		quadtreeFixture(
			"quadtree-odd-canvas",
			{ width: 10, height: 6 },
			(x) => (x === 8 || x === 9 ? WHITE : BLACK),
			density0,
			sizes,
			"A 10 by 6 canvas: the partly visible 4 px cell at the right averages only its two visible columns, so it stays white.",
			[rgbaPixel(9, 0, ON), rgbaPixel(8, 5, ON), rgbaPixel(2, 5, OFF)],
		),
		quadtreeFixture(
			"quadtree-single-pixel-cells",
			square8,
			(x, y) => (x % 3 === 0 || y === 5 ? WHITE : BLACK),
			density1,
			{ ...sizes, "Min Cell": 1, "Max Cell": 1 },
			"One pixel cells: every pixel is its own source pixel, so the output is the source's pattern.",
			[
				rgbaPixel(0, 0, ON),
				rgbaPixel(1, 0, OFF),
				rgbaPixel(3, 0, ON),
				rgbaPixel(2, 2, OFF),
				rgbaPixel(2, 5, ON),
			],
		),
		quadtreeFixture(
			"quadtree-alpha",
			square8,
			(x) => [255, 255, 255, x < 2 ? 255 : 0],
			density0,
			sizes,
			"Alpha is averaged over the visible pixels, colour weighted by it: two opaque white columns and two clear ones give white at half alpha; a clear cell stays clear.",
			[rgbaPixel(1, 1, [1, 1, 1, 0.5]), rgbaPixel(5, 1, [0, 0, 0, 0])],
		),
		quadtreeFixture(
			"quadtree-centre",
			square8,
			(x, y) => (x === 2 && y === 1 ? BLACK : WHITE),
			density0,
			{ ...sizes, "Cell Color": 1 },
			"Centre colour takes the pixel at the cell's centre: of a 4 px cell's middle four, the one right of and above the centre. The black pixel at (2, 1) colours its whole cell.",
			[rgbaPixel(0, 0, OFF), rgbaPixel(3, 3, OFF), rgbaPixel(5, 1, ON)],
		),
		quadtreeFixture(
			"quadtree-outline",
			square8,
			() => WHITE,
			density0,
			{ "Min Cell": 4, "Max Cell": 4, Threshold: 0.5, "Cell Color": 0, "Outline Width": 1 },
			"A 1 px black outline inside each 4 px cell: its edge pixels are black, its interior white.",
			[rgbaPixel(0, 0, OFF), rgbaPixel(3, 0, OFF), rgbaPixel(1, 1, ON), rgbaPixel(2, 2, ON)],
		),
		quadtreeFixture(
			"quadtree-swapped-sizes",
			square16,
			(x) => (x < 8 ? WHITE : BLACK),
			density0,
			{ ...sizes, "Min Cell": 6, "Max Cell": 3 },
			"Min 6 above max 3: the sizes swap and round to 4 and 8 px. Density 0 keeps 8 px cells, so the left half is white and the right black.",
			[rgbaPixel(1, 1, ON), rgbaPixel(9, 1, OFF)],
		),
	];
}

const colour = (id: string, [x, y, z, w]: Rgba): TestNode => ({
	id,
	type: "declare",
	data: { types: { declare: "vec4f" }, values: { x, y, z, w } },
});

/**
 * `std-blend` over white: from an image, so the group runs per pixel, or a
 * constant, so the whole blend is a frame value.
 */
function blendFixture(
	over: "image" | "constant",
	name: string,
	description: string,
	blend: Rgba,
	values: Record<string, number>,
	expected: Rgba,
): Fixture {
	const group = "std-blend";
	const size: Size = { width: 4, height: 4 };
	const base = painted("base", size, () => WHITE);
	const image = over === "image";
	const baseNodes: TestNode[] = image
		? [
				{ id: "base", type: "image", data: { asset: "base" } },
				{ id: "read", type: "sample-texture" },
			]
		: [colour("read", [1, 1, 1, 1])];
	const baseLinks: TestLink[] = image ? [["base", "texture", "read", "texture"]] : [];
	const model = graph(
		[
			...baseNodes,
			colour("blend", blend),
			{
				id: "blended",
				type: "node-group",
				group,
				data: {
					values: Object.fromEntries(
						Object.entries(values).map(([label, v]) => [
							socket(group, "inputs", label),
							v,
						]),
					),
				},
			},
		],
		[
			...baseLinks,
			["read", image ? "color" : "value", "blended", socket(group, "inputs", "Base")],
			["blend", "value", "blended", socket(group, "inputs", "Blend")],
			["blended", socket(group, "outputs", "Color"), "out", "color"],
		],
		image ? [base.asset] : [],
	);
	return {
		name,
		model,
		expect: {
			description,
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			checks: [
				{
					kind: "pixels",
					tolerance: { abs: 0.002, rel: 0 },
					pixels: [rgbaPixel(0, 0, expected)],
				},
			],
		},
		files: new Map(image ? [["assets/images/base.png", base.bytes]] : []),
	};
}

function blendFixtures(): Fixture[] {
	return [
		blendFixture(
			"image",
			"blend-normal-out-of-range",
			"Normal passes a colour past 0 and 1 through unchanged.",
			[2.5, -0.5, 1.5, 1],
			{ Mode: 0, Space: 1 },
			[2.5, -0.5, 1.5, 1],
		),
		blendFixture(
			"image",
			"blend-multiply-linear",
			"Multiply in linear space: white times a half is a half.",
			[0.5, 0.5, 0.5, 1],
			{ Mode: 3, Space: 1 },
			[0.5, 0.5, 0.5, 1],
		),
		blendFixture(
			"image",
			"blend-difference-linear",
			"Difference in linear space: white less a quarter is three quarters.",
			[0.25, 0.25, 0.25, 1],
			{ Mode: 19, Space: 1 },
			[0.75, 0.75, 0.75, 1],
		),
		blendFixture(
			"image",
			"blend-alpha-layer",
			"A half-opaque blue over opaque white in linear space: the result is opaque, half white and half blue.",
			[0, 0, 1, 0.5],
			{ Mode: 0, Space: 1 },
			[0.5, 0.5, 1, 1],
		),
		blendFixture(
			"constant",
			"blend-constant",
			"Every input constant, so the CPU blends: perceptual Multiply by white leaves the blend's colour.",
			[0.5, 0.25, 0.75, 1],
			{ Mode: 3, Space: 0 },
			[0.5, 0.25, 0.75, 1],
		),
	];
}

// Compute passes

/** Each channel 0 or 255, so inverting it is exact in linear light. */
const SWITCHED: Paint = (x, y) => [
	x % 2 === 0 ? 255 : 0,
	y % 2 === 0 ? 255 : 0,
	(x + y) % 2 === 0 ? 255 : 0,
	255,
];

const INVERTED_POINTS: [number, number][] = [
	[0, 0],
	[1, 0],
	[0, 1],
	[3, 2],
	[2, 3],
];

/** `paint` at each point, inverted: what a compute zone subtracting each colour from one gives, alpha kept. */
function invertedAt(paint: Paint, points: [number, number][]): Pixel[] {
	return points.map(([x, y]) => {
		const [r, g, b, a] = paint(x, y);
		return rgbaPixel(x, y, [1 - r / 255, 1 - g / 255, 1 - b / 255, a / 255]);
	});
}

/** Why the compute zone fixtures run on WebGPU alone. */
const COMPUTE_BACKENDS = {
	webgl2: "Compute passes need WebGPU: WebGL 2 has no compute, so this fixture runs on WebGPU alone.",
};

/** The compute output node's item, which every compute zone fixture writes its texels to. */
const ZONE_ITEM = {
	id: "item",
	label: "Item",
	type: "vec4f" as const,
	format: "rgba16float" as const,
};

/**
 * An image inverted in a compute zone, which reads it at each invocation's UV
 * and writes each texel's colour minus one (alpha kept), sampled by the frame.
 * With `iterations`, the zone is nested in a Repeat Passes zone that reads the
 * image as its item and inverts it on each iteration.
 */
function computeInvertFixture(name: string, description: string, iterations?: number): Fixture {
	const size: Size = { width: 4, height: 4 };
	const base = painted("base", size, SWITCHED);
	const image: TestNode = { id: "base", type: "image", data: { asset: "base" } };
	const zone: TestNode[] = [
		{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
		{
			id: "zout",
			type: "compute-output",
			data: {
				items: [ZONE_ITEM],
				settings: { workgroupSize: "8x8", texelsPerWorkgroup: "8x8" },
			},
		},
	];
	// 1 - colour, alpha kept: colour times (-1, -1, -1, 1), plus (1, 1, 1, 0).
	const body: TestNode[] = [
		{ id: "read", type: "sample-texture" },
		colour("sign", [-1, -1, -1, 1]),
		{ id: "flip", type: "mul" },
		colour("lift", [1, 1, 1, 0]),
		{ id: "invert", type: "add" },
	];
	const bodyLinks: TestLink[] = [
		["zin", "uv", "read", "uv"],
		["read", "color", "flip", "operands"],
		["sign", "value", "flip", "operands"],
		["flip", "result", "invert", "operands"],
		["lift", "value", "invert", "operands"],
		["invert", "result", "zout", "item"],
	];
	const framed: TestNode[] = [
		{ id: "uv", type: "uv" },
		{ id: "sample", type: "sample-texture" },
	];
	const framedLinks: TestLink[] = [
		["zout", "item", "sample", "texture"],
		["uv", "uv", "sample", "uv"],
		["sample", "color", "out", "color"],
	];
	const nodes: TestNode[] = [...zone, ...body, ...framed];
	const links: TestLink[] = [];
	if (iterations === undefined) {
		nodes.push(image);
		links.push(["base", "texture", "read", "texture"], ...bodyLinks, ...framedLinks);
	} else {
		nodes.push(
			{
				id: "start",
				type: "pass-repeat-input",
				data: { pairedOutput: "end", values: { iterations } },
			},
			{
				id: "end",
				type: "pass-repeat-output",
				data: {
					items: [{ id: "item", label: "Item", type: "texture", size: "scale" }],
					values: { "scale:item": 1 },
				},
			},
			image,
			{
				id: "next",
				type: "render-texture",
				data: {
					...renderItem(FORMAT),
					settings: { mode: "scale", mips: "off" },
					values: { scale: 1, pixels: { x: 256, y: 256 } },
				},
			},
		);
		links.push(
			["base", "texture", "start", "item"],
			["start", "item", "zin", "from"],
			["start", "item", "read", "texture"],
			...bodyLinks,
			["zout", "item", "sample", "texture"],
			["uv", "uv", "sample", "uv"],
			["sample", "color", "next", "item"],
			["next", "item", "end", "item"],
			["end", "item", "out", "color"],
		);
	}
	return {
		name,
		model: graph(nodes, links, [base.asset]),
		expect: {
			description,
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			backends: COMPUTE_BACKENDS,
			checks: [
				{
					kind: "pixels",
					tolerance: { abs: 0.002, rel: 0 },
					pixels: invertedAt(SWITCHED, INVERTED_POINTS),
				},
			],
		},
		files: new Map([["assets/images/base.png", base.bytes]]),
	};
}

/**
 * Each texel's invocation writes its workgroup and its local index: 4 by 4
 * workgroups of 2 by 2 texels, so the texel (x, y) is workgroup (x / 2, y / 2)
 * and local index (y % 2) * 4 + x % 2, written as red, green and blue.
 */
function computeInvocationFixture(): Fixture {
	const size: Size = { width: 4, height: 4 };
	const nodes: TestNode[] = [
		{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
		{
			id: "zout",
			type: "compute-output",
			data: {
				items: [ZONE_ITEM],
				settings: { workgroupSize: "4x4", texelsPerWorkgroup: "2x2" },
			},
		},
		{ id: "inv", type: "invocation" },
		{ id: "split", type: "separate-vector" },
		{ id: "toX", type: "to-float" },
		{ id: "toY", type: "to-float" },
		{ id: "toIndex", type: "to-float" },
		{
			id: "pack",
			type: "declare",
			data: { types: { declare: "vec4f" }, values: { w: 1 } },
		},
		{ id: "uv", type: "uv" },
		{ id: "sample", type: "sample-texture" },
	];
	const links: TestLink[] = [
		["inv", "workgroup", "split", "v"],
		["split", "x", "toX", "e"],
		["split", "y", "toY", "e"],
		["inv", "local_index", "toIndex", "e"],
		["toX", "result", "pack", "x"],
		["toY", "result", "pack", "y"],
		["toIndex", "result", "pack", "z"],
		["pack", "value", "zout", "item"],
		["zout", "item", "sample", "texture"],
		["uv", "uv", "sample", "uv"],
		["sample", "color", "out", "color"],
	];
	const pixels: Pixel[] = [];
	for (let y = 0; y < 4; y++) {
		for (let x = 0; x < 4; x++) {
			pixels.push(
				rgbaPixel(x, y, [Math.floor(x / 2), Math.floor(y / 2), (y % 2) * 4 + (x % 2), 1]),
			);
		}
	}
	return {
		name: "feature-compute-zone-invocation",
		model: graph(nodes, links),
		expect: {
			description:
				"A 4 by 4 compute zone of 2 by 2 texels per 4 by 4 workgroup, each texel written with its invocation's workgroup (red and green) and local index (blue): the texel (x, y) is workgroup (x / 2, y / 2) and local index (y % 2) * 4 + x % 2.",
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			backends: COMPUTE_BACKENDS,
			checks: [{ kind: "pixels", tolerance: { abs: 0.002, rel: 0 }, pixels }],
		},
	};
}

/**
 * Workgroup memory exchange: a 4 by 4 workgroup of one texel per invocation
 * shares its local index, and each invocation reads its neighbour's, the next
 * index clamped to the last. The texel (x, y) is local index y * 4 + x, so it
 * holds that index in red and its neighbour's in green.
 */
function computeShareFixture(): Fixture {
	const size: Size = { width: 4, height: 4 };
	const nodes: TestNode[] = [
		{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
		{
			id: "zout",
			type: "compute-output",
			data: {
				items: [ZONE_ITEM],
				settings: { workgroupSize: "4x4", texelsPerWorkgroup: "4x4" },
			},
		},
		{ id: "inv", type: "invocation" },
		{ id: "share", type: "workgroup-share" },
		{ id: "read", type: "workgroup-read" },
		{
			id: "one",
			type: "declare",
			data: { types: { declare: "u32" }, values: { x: 1 } },
		},
		{ id: "next", type: "add" },
		{ id: "toOwn", type: "to-float" },
		{ id: "toNext", type: "to-float" },
		{
			id: "pack",
			type: "declare",
			data: { types: { declare: "vec4f" }, values: { w: 1 } },
		},
		{ id: "uv", type: "uv" },
		{ id: "sample", type: "sample-texture" },
	];
	const links: TestLink[] = [
		["inv", "local_index", "share", "value"],
		["share", "shared", "read", "shared"],
		["one", "value", "next", "operands"],
		["inv", "local_index", "next", "operands"],
		["next", "result", "read", "index"],
		["read", "value", "toNext", "e"],
		["inv", "local_index", "toOwn", "e"],
		["toOwn", "result", "pack", "x"],
		["toNext", "result", "pack", "y"],
		["pack", "value", "zout", "item"],
		["zout", "item", "sample", "texture"],
		["uv", "uv", "sample", "uv"],
		["sample", "color", "out", "color"],
	];
	const pixels: Pixel[] = [];
	for (let y = 0; y < 4; y++) {
		for (let x = 0; x < 4; x++) {
			const own = y * 4 + x;
			pixels.push(rgbaPixel(x, y, [own, Math.min(own + 1, 15), 0, 1]));
		}
	}
	return {
		name: "feature-compute-zone-share",
		model: graph(nodes, links),
		expect: {
			description:
				"A 4 by 4 compute zone of one 4 by 4 workgroup, one invocation per texel. Each invocation shares its local index through workgroup memory and reads its neighbour's, the next index clamped to the last: the texel (x, y) is red y * 4 + x and green min(y * 4 + x + 1, 15).",
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			backends: COMPUTE_BACKENDS,
			checks: [{ kind: "pixels", tolerance: { abs: 0.002, rel: 0 }, pixels }],
		},
	};
}

/** The project's own group in `computeGroupShareFixture`: its value shared through workgroup memory, read back at its index. */
const TILE = "5d0a8c2e-7b1f-4c3a-9e2d-1a2b3c4d5e6f";

const TILE_DEFINITION: GraphProject["definitions"][string] = {
	nodes: [
		{ id: "tile-in", type: "group-input", data: {}, position: { x: 0, y: 0 } },
		{ id: "tile-share", type: "workgroup-share", data: {}, position: { x: 0, y: 0 } },
		{ id: "tile-read", type: "workgroup-read", data: {}, position: { x: 0, y: 0 } },
		{ id: "tile-out", type: "group-output", data: {}, position: { x: 0, y: 0 } },
	],
	edges: [
		{
			id: "0",
			source: "tile-in",
			sourceHandle: "value",
			target: "tile-share",
			targetHandle: "value",
		},
		{
			id: "1",
			source: "tile-in",
			sourceHandle: "index",
			target: "tile-read",
			targetHandle: "index",
		},
		{
			id: "2",
			source: "tile-share",
			sourceHandle: "shared",
			target: "tile-read",
			targetHandle: "shared",
		},
		{
			id: "3",
			source: "tile-read",
			sourceHandle: "value",
			target: "tile-out",
			targetHandle: "out",
		},
	],
	inputs: [
		{ id: "value", label: "Value", type: "f32" },
		{ id: "index", label: "Index", type: "u32" },
	],
	outputs: [{ id: "out", label: "Out", type: "f32" }],
	label: "Tile",
};

/**
 * The compute zone of `computeShareFixture`, its neighbour exchange made by a group
 * called twice: the first call reads the next invocation's value, the second its own,
 * so the texel (x, y) is red y * 4 + x and green min(y * 4 + x + 1, 15), as before.
 */
function computeGroupShareFixture(): Fixture {
	const size: Size = { width: 4, height: 4 };
	const nodes: TestNode[] = [
		{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
		{
			id: "zout",
			type: "compute-output",
			data: {
				items: [ZONE_ITEM],
				settings: { workgroupSize: "4x4", texelsPerWorkgroup: "4x4" },
			},
		},
		{ id: "inv", type: "invocation" },
		{
			id: "one",
			type: "declare",
			data: { types: { declare: "u32" }, values: { x: 1 } },
		},
		{ id: "next", type: "add" },
		{ id: "toOwn", type: "to-float" },
		{ id: "tileNext", type: "node-group", group: TILE },
		{ id: "tileOwn", type: "node-group", group: TILE },
		{
			id: "pack",
			type: "declare",
			data: { types: { declare: "vec4f" }, values: { w: 1 } },
		},
		{ id: "uv", type: "uv" },
		{ id: "sample", type: "sample-texture" },
	];
	const links: TestLink[] = [
		["inv", "local_index", "toOwn", "e"],
		["toOwn", "result", "tileNext", "value"],
		["toOwn", "result", "tileOwn", "value"],
		["one", "value", "next", "operands"],
		["inv", "local_index", "next", "operands"],
		["next", "result", "tileNext", "index"],
		["inv", "local_index", "tileOwn", "index"],
		["tileOwn", "out", "pack", "x"],
		["tileNext", "out", "pack", "y"],
		["pack", "value", "zout", "item"],
		["zout", "item", "sample", "texture"],
		["uv", "uv", "sample", "uv"],
		["sample", "color", "out", "color"],
	];
	const pixels: Pixel[] = [];
	for (let y = 0; y < 4; y++) {
		for (let x = 0; x < 4; x++) {
			const own = y * 4 + x;
			pixels.push(rgbaPixel(x, y, [own, Math.min(own + 1, 15), 0, 1]));
		}
	}
	return {
		name: "feature-compute-zone-group-share",
		model: graph(nodes, links, [], { [TILE]: TILE_DEFINITION }),
		expect: {
			description:
				"A 4 by 4 compute zone of one 4 by 4 workgroup, one invocation per texel, calling a group that shares its value through workgroup memory twice: the texel (x, y) is red y * 4 + x and green min(y * 4 + x + 1, 15), as the zone's own neighbour exchange gives.",
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			backends: COMPUTE_BACKENDS,
			checks: [{ kind: "pixels", tolerance: { abs: 0.002, rel: 0 }, pixels }],
		},
	};
}

/**
 * The greys video inverted in a compute zone: the zone samples the video at each
 * invocation's UV and the frame samples the zone's item. Each shown grey is
 * linear, so its inverse is one minus it.
 */
async function computeVideoInvertFixture(): Promise<Fixture> {
	const { asset, bytes, file, frames, fps } = await greysVideo();
	const size: Size = { width: 8, height: 8 };
	const shown = [12, 18];
	const nodes: TestNode[] = [
		{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
		{
			id: "zout",
			type: "compute-output",
			data: {
				items: [ZONE_ITEM],
				settings: { workgroupSize: "8x8", texelsPerWorkgroup: "8x8" },
			},
		},
		{
			id: "video",
			type: "video",
			data: { asset: "greys", playback: { ...DEFAULT_PLAYBACK, end: "hold" } },
		},
		{ id: "read", type: "sample-texture" },
		colour("sign", [-1, -1, -1, 1]),
		{ id: "flip", type: "mul" },
		colour("lift", [1, 1, 1, 0]),
		{ id: "invert", type: "add" },
		{ id: "uv", type: "uv" },
		{ id: "sample", type: "sample-texture" },
	];
	const links: TestLink[] = [
		["video", "texture", "read", "texture"],
		["zin", "uv", "read", "uv"],
		["read", "color", "flip", "operands"],
		["sign", "value", "flip", "operands"],
		["flip", "result", "invert", "operands"],
		["lift", "value", "invert", "operands"],
		["invert", "result", "zout", "item"],
		["zout", "item", "sample", "texture"],
		["uv", "uv", "sample", "uv"],
		["sample", "color", "out", "color"],
	];
	const shade = (k: number) => 1 - srgbToLinear(Math.round((255 * k) / frames) / 255);
	return {
		name: "feature-compute-zone-video-invert",
		model: graph(nodes, links, [asset]),
		expect: {
			description:
				"The greys video inverted in an 8 by 8 compute zone of one 8 by 8 workgroup, one invocation per texel: at frames 12 and 18 the centre's red and green are one minus the grey shown.",
			size,
			format: FORMAT,
			frames: shown.map((i) => ({ time: i / fps, delta: 1 / fps, frame: i })),
			backends: COMPUTE_BACKENDS,
			checks: shown.map((i, j) => ({
				kind: "pixels" as const,
				frame: j,
				tolerance: { abs: 0.002, rel: 0 },
				pixels: [pixel(4, 4, shade(i), shade(i))],
			})),
		},
		files: new Map([[file, bytes]]),
	};
}

/** A 16 by 16 pattern whose 8 by 8 blocks have distinct averages in each channel. */
const MOSAIC: Paint = (x, y) => [
	(x * 37 + y * 11) % 256,
	(x * 5 + y * 29) % 256,
	((x ^ y) * 13) % 256,
	255,
];

/** A 16 by 16 image, asset "base", that `nodes` draw with each of its 8 by 8 blocks replaced by its mean. */
function blockAverageFixture(
	name: string,
	description: string,
	nodes: TestNode[],
	links: TestLink[],
): Fixture {
	const size: Size = { width: 16, height: 16 };
	const source = painted("base", size, MOSAIC);
	const blockMean = (bx: number, by: number): Rgba => {
		const sum: Rgba = [0, 0, 0, 0];
		for (let y = by * 8; y < by * 8 + 8; y++) {
			for (let x = bx * 8; x < bx * 8 + 8; x++) {
				const value = MOSAIC(x, y);
				// The image is sampled as sRGB, so each texel is decoded before the mean.
				for (let c = 0; c < 4; c++)
					sum[c] = (sum[c] ?? 0) + srgbToLinear((value[c] ?? 0) / 255);
			}
		}
		return sum.map((v) => v / 64) as Rgba;
	};
	const points: [number, number][] = [
		[1, 2],
		[9, 3],
		[2, 13],
		[14, 12],
	];
	return {
		name,
		model: graph(nodes, links, [source.asset]),
		expect: {
			description,
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			backends: COMPUTE_BACKENDS,
			checks: [
				{
					kind: "pixels",
					tolerance: { abs: 0.002, rel: 0 },
					pixels: points.map(([x, y]) =>
						rgbaPixel(x, y, blockMean(Math.floor(x / 8), Math.floor(y / 8))),
					),
				},
			],
		},
		files: new Map([["assets/images/base.png", source.bytes]]),
	};
}

/**
 * Each 8 by 8 block of a 16 by 16 image averaged in one compute zone. Each
 * workgroup is a block: each invocation shares its sample through workgroup
 * memory, then a Repeat zone of 64 iterations reads every invocation's sample
 * with the iteration as the index and sums them, and the mean is the sum over 64.
 */
function computeBlockAverageFixture(): Fixture {
	const nodes: TestNode[] = [
		{ id: "base", type: "image", data: { asset: "base" } },
		{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
		{
			id: "zout",
			type: "compute-output",
			data: {
				items: [ZONE_ITEM],
				settings: { workgroupSize: "8x8", texelsPerWorkgroup: "8x8" },
			},
		},
		{ id: "read", type: "sample-texture" },
		{ id: "share", type: "workgroup-share" },
		colour("zero", [0, 0, 0, 0]),
		// The sum starts at zero, computed from the zone's sample so the Repeat zone is nested in the
		// compute zone: a constant start would leave its Reads outside the zone.
		{ id: "seed", type: "mul" },
		{
			id: "start",
			type: "repeat-input",
			data: { pairedOutput: "end", values: { iterations: 64 } },
		},
		{
			id: "end",
			type: "repeat-output",
			data: { items: [{ id: "sum", label: "Sum", type: "vec4f" }] },
		},
		{ id: "fetch", type: "workgroup-read" },
		{ id: "add", type: "add" },
		colour("scale", [1 / 64, 1 / 64, 1 / 64, 1 / 64]),
		{ id: "mean", type: "mul" },
		{ id: "uv", type: "uv" },
		{ id: "sample", type: "sample-texture" },
	];
	const links: TestLink[] = [
		["base", "texture", "read", "texture"],
		["zin", "uv", "read", "uv"],
		["read", "color", "share", "value"],
		["read", "color", "seed", "operands"],
		["zero", "value", "seed", "operands"],
		["seed", "result", "start", "sum"],
		["share", "shared", "fetch", "shared"],
		["start", "iteration", "fetch", "index"],
		["fetch", "value", "add", "operands"],
		["start", "sum", "add", "operands"],
		["add", "result", "end", "sum"],
		["end", "sum", "mean", "operands"],
		["scale", "value", "mean", "operands"],
		["mean", "result", "zout", "item"],
		["zout", "item", "sample", "texture"],
		["uv", "uv", "sample", "uv"],
		["sample", "color", "out", "color"],
	];
	return blockAverageFixture(
		"feature-compute-zone-block-average",
		"Each 8 by 8 block of a 16 by 16 image is its mean in a compute zone of 8 by 8 workgroups: each invocation shares its texel through workgroup memory, and a Repeat zone of 64 Workgroup Reads sums the block.",
		nodes,
		links,
	);
}

function computeFixtures(): Fixture[] {
	return [
		computeInvertFixture(
			"feature-compute-zone-invert",
			"A 4 by 4 image inverted in a compute zone, one invocation per texel: each colour channel becomes one minus its value, alpha kept, and the frame samples the zone's item.",
		),
		computeInvertFixture(
			"feature-compute-zone-in-repeat",
			"The same inversion in a compute zone nested in a Repeat Passes zone of three iterations: the odd count inverts once.",
			3,
		),
		computeInvocationFixture(),
		computeShareFixture(),
		computeGroupShareFixture(),
		computeBlockAverageFixture(),
	];
}

// Scatter

type ScatterNodes = { nodes: TestNode[]; links: TestLink[] };

/**
 * A compute zone writing its item at `position`, `x` and `y` node outputs, with
 * `value`'s output, over an image of `size`, which the frame samples.
 */
function scatterZone(
	value: [string, string],
	x: [string, string],
	y: [string, string],
	{ nodes, links }: ScatterNodes,
): GraphModel {
	return graph(
		[
			{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
			{ id: "zout", type: "compute-output", data: { items: [ZONE_ITEM] } },
			{ id: "texel", type: "separate-vector" },
			{ id: "position", type: "declare", data: { types: { declare: "vec2i" } } },
			{ id: "uv", type: "uv" },
			{ id: "sample", type: "sample-texture" },
			...nodes,
		],
		[
			["zin", "texel", "texel", "v"],
			...links,
			[...x, "position", "x"],
			[...y, "position", "y"],
			["position", "value", "zout", "position:item"],
			[...value, "zout", "item"],
			["zout", "item", "sample", "texture"],
			["uv", "uv", "sample", "uv"],
			["sample", "color", "out", "color"],
		],
	);
}

/** The texel's x and y as red and green, opaque. */
function texelColour(): ScatterNodes {
	return {
		nodes: [
			{ id: "red", type: "to-float" },
			{ id: "green", type: "to-float" },
			{
				id: "colour",
				type: "declare",
				data: { types: { declare: "vec4f" }, values: { w: 1 } },
			},
		],
		links: [
			["texel", "x", "red", "e"],
			["texel", "y", "green", "e"],
			["red", "result", "colour", "x"],
			["green", "result", "colour", "y"],
		],
	};
}

const TRANSPARENT = [0, 0, 0, 0];

function scatterFixture(
	name: string,
	description: string,
	times: number[],
	model: GraphModel,
	pixels: Pixel[],
): Fixture {
	return {
		name,
		model,
		expect: {
			description,
			size: { width: 8, height: 8 },
			format: FORMAT,
			frames: times.map((time, frame) => ({ time, delta: 1 / 60, frame })),
			backends: COMPUTE_BACKENDS,
			checks: [{ kind: "pixels", tolerance: { abs: 0.002, rel: 0 }, pixels }],
		},
	};
}

function scatterShiftFixture(): Fixture {
	const colours = texelColour();
	const model = scatterZone(["colour", "value"], ["right", "result"], ["down", "result"], {
		nodes: [
			{ id: "three", type: "declare", data: { types: { declare: "u32" }, values: { x: 3 } } },
			{ id: "one", type: "declare", data: { types: { declare: "u32" }, values: { x: 1 } } },
			{ id: "right", type: "add" },
			{ id: "down", type: "add" },
			// After the scalars: the plan reuse test links a project's first `declare` into its maths.
			...colours.nodes,
		],
		links: [
			...colours.links,
			["texel", "x", "right", "operands"],
			["three", "value", "right", "operands"],
			["texel", "y", "down", "operands"],
			["one", "value", "down", "operands"],
		],
	});
	return scatterFixture(
		"compute-scatter-shift",
		"Each invocation writes its texel's x and y, as red and green, three texels right and one down of it: the image is shifted, and the band nothing was written to is transparent.",
		[0],
		model,
		[
			rgbaPixel(0, 0, TRANSPARENT),
			rgbaPixel(2, 4, TRANSPARENT),
			rgbaPixel(5, 0, TRANSPARENT),
			rgbaPixel(3, 1, [0, 0, 0, 1]),
			rgbaPixel(5, 4, [2, 3, 0, 1]),
			rgbaPixel(7, 7, [4, 6, 0, 1]),
		],
	);
}

function scatterOutsideFixture(): Fixture {
	const colours = texelColour();
	const model = scatterZone(["colour", "value"], ["column", "result"], ["row", "value"], {
		nodes: [
			{ id: "across", type: "to-int" },
			{ id: "two", type: "declare", data: { types: { declare: "i32" }, values: { x: 2 } } },
			{
				id: "minus",
				type: "declare",
				data: { types: { declare: "i32" }, values: { x: -2 } },
			},
			{ id: "twice", type: "mul" },
			{ id: "column", type: "add" },
			{ id: "row", type: "declare", data: { types: { declare: "i32" }, values: { x: 0 } } },
			// After the scalars: the plan reuse test links a project's first `declare` into its maths.
			...colours.nodes,
		],
		links: [
			...colours.links,
			["texel", "x", "across", "e"],
			["across", "result", "twice", "operands"],
			["two", "value", "twice", "operands"],
			["twice", "result", "column", "operands"],
			["minus", "value", "column", "operands"],
		],
	});
	return scatterFixture(
		"compute-scatter-outside",
		"Each invocation writes its texel's x as red in the first row, at column 2x - 2: columns before the left edge or past the right one are written nowhere, the odd columns and the other rows stay transparent. The eight texels of a column collide, so only what they all wrote is checked.",
		[0],
		model,
		[
			pixel(0, 0, 1),
			rgbaPixel(1, 0, TRANSPARENT),
			pixel(2, 0, 2),
			pixel(4, 0, 3),
			pixel(6, 0, 4),
			rgbaPixel(7, 0, TRANSPARENT),
			rgbaPixel(0, 1, TRANSPARENT),
			rgbaPixel(6, 7, TRANSPARENT),
		],
	);
}

function scatterClearedFixture(): Fixture {
	const colours = texelColour();
	const model = scatterZone(["colour", "value"], ["right", "result"], ["texel", "y"], {
		nodes: [
			{ id: "time", type: "time" },
			number("four", 4),
			{ id: "scaled", type: "mul" },
			{ id: "shift", type: "to-uint" },
			{ id: "right", type: "add" },
			// After the scalars: the plan reuse test links a project's first `declare` into its maths.
			...colours.nodes,
		],
		links: [
			...colours.links,
			["time", "seconds", "scaled", "operands"],
			["four", "value", "scaled", "operands"],
			["scaled", "result", "shift", "e"],
			["texel", "x", "right", "operands"],
			["shift", "result", "right", "operands"],
		],
	});
	return scatterFixture(
		"compute-scatter-cleared",
		"An image written four texels right of each invocation's per second: whole at 0 s, and at 1 s its left half is transparent, the texture being cleared before each dispatch.",
		[0, 1],
		model,
		[
			rgbaPixel(0, 0, TRANSPARENT),
			rgbaPixel(3, 5, TRANSPARENT),
			rgbaPixel(4, 0, [0, 0, 0, 1]),
			rgbaPixel(7, 6, [3, 6, 0, 1]),
		],
	);
}

/** A Repeat Passes zone whose texture item a compute zone moves one texel right an iteration. */
function scatterPassesFixture(): Fixture {
	const model = graph(
		[
			{ id: "uv", type: "uv" },
			{ id: "across", type: "separate-vector" },
			number("wide", 8),
			{ id: "column", type: "mul" },
			{
				id: "colour",
				type: "declare",
				data: { types: { declare: "vec4f" }, values: { w: 1 } },
			},
			{ id: "drawn", type: "render-texture", data: renderItem(FORMAT) },
			{
				id: "start",
				type: "pass-repeat-input",
				data: { pairedOutput: "end", values: { iterations: 3 } },
			},
			{
				id: "end",
				type: "pass-repeat-output",
				data: {
					items: [{ id: "item", label: "Item", type: "texture", size: "scale" }],
					values: { "scale:item": 1 },
				},
			},
			{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
			{ id: "zout", type: "compute-output", data: { items: [ZONE_ITEM] } },
			{ id: "read", type: "load-texel" },
			{ id: "texel", type: "separate-vector" },
			{ id: "one", type: "declare", data: { types: { declare: "u32" }, values: { x: 1 } } },
			{ id: "right", type: "add" },
			{ id: "position", type: "declare", data: { types: { declare: "vec2i" } } },
		],
		[
			["uv", "uv", "across", "v"],
			["across", "x", "column", "operands"],
			["wide", "value", "column", "operands"],
			["column", "result", "colour", "x"],
			["colour", "value", "drawn", "item"],
			["drawn", "item", "start", "item"],
			["start", "item", "zin", "from"],
			["start", "item", "read", "texture"],
			["zin", "texel", "read", "texel"],
			["zin", "texel", "texel", "v"],
			["texel", "x", "right", "operands"],
			["one", "value", "right", "operands"],
			["right", "result", "position", "x"],
			["texel", "y", "position", "y"],
			["position", "value", "zout", "position:item"],
			["read", "value", "zout", "item"],
			["zout", "item", "end", "item"],
			["end", "item", "out", "color"],
		],
	);
	return scatterFixture(
		"compute-scatter-passes",
		"An image whose red is its column plus a half, moved one texel right by a scatter on each of three Repeat Passes iterations: shifted by three, the three columns left of it transparent.",
		[0],
		model,
		[
			rgbaPixel(0, 0, TRANSPARENT),
			rgbaPixel(2, 4, TRANSPARENT),
			pixel(3, 0, 0.5),
			pixel(5, 3, 2.5),
			pixel(7, 7, 4.5),
		],
	);
}

function scatterFixtures(): Fixture[] {
	return [
		scatterShiftFixture(),
		scatterOutsideFixture(),
		scatterClearedFixture(),
		scatterPassesFixture(),
	];
}

// Compute buffers

/** A compute zone of buffer items alone, dispatched over `domain` texels. */
function bufferZone(
	domain: Size,
	items: { id: string; type: "u32" | "i32" | "vec3f"; buffer: "write" | "add" | "min" | "max" }[],
	lengths: number,
): TestNode[] {
	return [
		{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
		{
			id: "zout",
			type: "compute-output",
			data: {
				items: items.map((item) => ({ ...item, label: item.id })),
				settings: { workgroupSize: "8x8", texelsPerWorkgroup: "8x8" },
				values: {
					domain_size: { x: domain.width, y: domain.height },
					...Object.fromEntries(items.map(({ id }) => [`length:${id}`, lengths])),
				},
			},
		},
	];
}

/** The nodes giving `column`, each pixel's own x of a frame `width` pixels wide, as a u32. */
function column(width: number): { nodes: TestNode[]; links: TestLink[] } {
	return {
		nodes: [
			{ id: "uv", type: "uv" },
			{ id: "across", type: "separate-vector" },
			number("wide", width),
			{ id: "scaled", type: "mul" },
			{ id: "column", type: "to-uint" },
		],
		links: [
			["uv", "uv", "across", "v"],
			["across", "x", "scaled", "operands"],
			["wide", "value", "scaled", "operands"],
			["scaled", "result", "column", "e"],
		],
	};
}

function bufferFixture(
	name: string,
	description: string,
	width: number,
	pixels: Pixel[],
	model: GraphModel,
	files?: Map<string, Uint8Array>,
): Fixture {
	return {
		name,
		model,
		expect: {
			description,
			size: { width, height: 1 },
			format: FORMAT,
			frames: [
				{ time: 0, delta: 1 / 60, frame: 0 },
				{ time: 1 / 60, delta: 1 / 60, frame: 1 },
			],
			backends: COMPUTE_BACKENDS,
			checks: [{ kind: "pixels", tolerance: { abs: 0.002, rel: 0 }, pixels }],
		},
		...(files === undefined ? {} : { files }),
	};
}

/** A histogram of an image by atomic add, and reads past its last element. */
function histogramFixture(): Fixture {
	const size = { width: 16, height: 16 };
	// White in the first three columns, so 48 texels of 256.
	const base = painted("base", size, (x) => (x < 3 ? WHITE : BLACK));
	const frame = column(4);
	const nodes: TestNode[] = [
		...bufferZone(size, [{ id: "bins", type: "u32", buffer: "add" }], 2),
		{ id: "base", type: "image", data: { asset: "base" } },
		{ id: "sample", type: "sample-texture" },
		{ id: "red", type: "separate-vector" },
		{ id: "bin", type: "to-uint" },
		{ id: "one", type: "declare", data: { types: { declare: "u32" }, values: { x: 1 } } },
		...frame.nodes,
		{ id: "read", type: "read-buffer" },
		{ id: "count", type: "to-float" },
	];
	const links: TestLink[] = [
		["base", "texture", "sample", "texture"],
		["zin", "uv", "sample", "uv"],
		["sample", "color", "red", "v"],
		["red", "x", "bin", "e"],
		["bin", "result", "zout", "index:bins"],
		["one", "value", "zout", "bins"],
		...frame.links,
		["zout", "bins", "read", "buffer"],
		["column", "result", "read", "index"],
		["read", "value", "count", "e"],
		["count", "result", "out", "color"],
	];
	return bufferFixture(
		"compute-buffer-histogram",
		"A 16 by 16 image, white in three columns, counted into two bins by atomic add in a compute zone with a buffer item only. The frame reads the bins left to right: 208 black texels, then 48 white, the last repeated for the indices past the end. The second frame counts again from zero.",
		4,
		[208, 48, 48, 48].map((count, x) => pixel(x, 0, count)),
		graph(nodes, links, [base.asset]),
		new Map([["assets/images/base.png", base.bytes]]),
	);
}

/** Plain writes of vectors, one per texel, some past the buffer's end. */
function bufferRangeFixture(): Fixture {
	const frame = column(4);
	const nodes: TestNode[] = [
		...bufferZone({ width: 8, height: 1 }, [{ id: "rows", type: "vec3f", buffer: "write" }], 3),
		{ id: "texel", type: "separate-vector" },
		{ id: "place", type: "to-float" },
		number("one", 1),
		{ id: "value", type: "add" },
		{ id: "row", type: "declare", data: { types: { declare: "vec3f" }, values: { y: 0.5 } } },
		...frame.nodes,
		{ id: "read", type: "read-buffer" },
	];
	const links: TestLink[] = [
		["zin", "texel", "texel", "v"],
		["texel", "x", "zout", "index:rows"],
		["texel", "x", "place", "e"],
		["place", "result", "value", "operands"],
		["one", "value", "value", "operands"],
		["value", "result", "row", "x"],
		["row", "value", "zout", "rows"],
		...frame.links,
		["zout", "rows", "read", "buffer"],
		["column", "result", "read", "index"],
		["read", "value", "out", "color"],
	];
	return bufferFixture(
		"compute-buffer-past-the-end",
		"Eight invocations each write a vec3f at its texel's x into a buffer of three elements: the five past the end write nothing. The frame reads four elements left to right, the fourth clamped to the last, each red one more than its index and green a half.",
		4,
		[1, 2, 3, 3].map((red, x) => pixel(x, 0, red, 0.5)),
		graph(nodes, links),
	);
}

/** Atomic min and max, one element written by eight invocations and one untouched. */
function bufferExtremesFixture(): Fixture {
	const frame = column(2);
	const nodes: TestNode[] = [
		...bufferZone(
			{ width: 8, height: 1 },
			[
				{ id: "low", type: "u32", buffer: "min" },
				{ id: "high", type: "i32", buffer: "max" },
			],
			2,
		),
		{ id: "texel", type: "separate-vector" },
		{ id: "five", type: "declare", data: { types: { declare: "u32" }, values: { x: 5 } } },
		{ id: "value", type: "add" },
		{ id: "signed", type: "to-int" },
		...frame.nodes,
		{ id: "readLow", type: "read-buffer" },
		{ id: "readHigh", type: "read-buffer" },
		{ id: "asLow", type: "to-float" },
		{ id: "asHigh", type: "to-float" },
		{ id: "both", type: "add" },
		number("perU32", 2 ** -32),
		number("perI32", 2 ** -31),
		{ id: "lowShare", type: "mul" },
		{ id: "highShare", type: "mul" },
		{ id: "pack", type: "declare", data: { types: { declare: "vec4f" }, values: { w: 1 } } },
	];
	const links: TestLink[] = [
		["zin", "texel", "texel", "v"],
		["texel", "x", "value", "operands"],
		["five", "value", "value", "operands"],
		["value", "result", "zout", "low"],
		["value", "result", "signed", "e"],
		["signed", "result", "zout", "high"],
		...frame.links,
		["zout", "low", "readLow", "buffer"],
		["zout", "high", "readHigh", "buffer"],
		["column", "result", "readLow", "index"],
		["column", "result", "readHigh", "index"],
		["readLow", "value", "asLow", "e"],
		["readHigh", "value", "asHigh", "e"],
		["asLow", "result", "both", "operands"],
		["asHigh", "result", "both", "operands"],
		["asLow", "result", "lowShare", "operands"],
		["perU32", "value", "lowShare", "operands"],
		["asHigh", "result", "highShare", "operands"],
		["perI32", "value", "highShare", "operands"],
		["both", "result", "pack", "x"],
		["lowShare", "result", "pack", "y"],
		["highShare", "result", "pack", "z"],
		["pack", "value", "out", "color"],
	];
	return bufferFixture(
		"compute-buffer-min-max",
		"Eight invocations write 5 to 12 into the first element of an atomic min and an atomic max buffer. The first pixel's red is their sum, 5 plus 12. The second pixel reads the elements nothing wrote, as their identities: the largest u32, green 1 once divided by 2 to the 32, and the smallest i32, blue -1.",
		2,
		[
			{ x: 0, y: 0, rgba: [17, 0, 0, null] },
			{ x: 1, y: 0, rgba: [null, 1, -1, null] },
		],
		graph(nodes, links),
	);
}

// Buffers kept by Simulation and Repeat Passes zones

/** A compute zone `id` writing one u32 buffer item `out`, one element per invocation. */
function stepZone(id: string, length: number | null, mode: "write" | "add" = "write"): TestNode[] {
	return [
		{ id: `${id}in`, type: "compute-input", data: { pairedOutput: `${id}out` } },
		{
			id: `${id}out`,
			type: "compute-output",
			data: {
				items: [{ id: "out", label: "Out", type: "u32", buffer: mode }],
				settings: { workgroupSize: "8x8", texelsPerWorkgroup: "8x8" },
				values:
					length === null
						? {}
						: { domain_size: { x: length, y: 1 }, "length:out": length },
			},
		},
	];
}

/** Each invocation's own x in the zone `id`, as a u32. */
function invocation(id: string): { nodes: TestNode[]; links: TestLink[] } {
	return {
		nodes: [
			{ id: `${id}texel`, type: "separate-vector" },
			{ id: `${id}x`, type: "to-uint" },
		],
		links: [
			[`${id}in`, "texel", `${id}texel`, "v"],
			[`${id}texel`, "x", `${id}x`, "e"],
		],
	};
}

const BINS = { id: "bins", label: "Bins", type: "buffer<u32>" as const };

function frames(list: [frame: number, time: number][]): GpuFixture["frames"] {
	return list.map(([frame, time]) => ({ time, delta: 1 / 60, frame }));
}

function stateFixture(
	name: string,
	description: string,
	width: number,
	drawn: GpuFixture["frames"],
	expected: number[][],
	model: GraphModel,
	files?: Map<string, Uint8Array>,
): Fixture {
	return {
		name,
		model,
		expect: {
			description,
			size: { width, height: 1 },
			format: "rgba32float",
			frames: drawn,
			backends: COMPUTE_BACKENDS,
			checks: expected.map((values, frame) => ({
				kind: "pixels",
				frame,
				tolerance: { abs: 0, rel: 0 },
				pixels: values.map((value, x) => pixel(x, 0, value)),
			})),
		},
		...(files === undefined ? {} : { files }),
	};
}

/** The frame reading `zone`'s buffer `item` at `index`. */
function shownBuffer(
	zone: string,
	item: string,
	index: [string, string],
): { nodes: TestNode[]; links: TestLink[] } {
	return {
		nodes: [
			{ id: "read", type: "read-buffer" },
			{ id: "count", type: "to-float" },
		],
		links: [
			[zone, item, "read", "buffer"],
			[...index, "read", "index"],
			["read", "value", "count", "e"],
			["count", "result", "out", "color"],
		],
	};
}

/** A histogram of an image added to a Simulation's buffer every frame. */
function stateHistogramFixture(): Fixture {
	const size = { width: 16, height: 16 };
	const base = painted("base", size, (x) => (x < 3 ? WHITE : BLACK));
	const frame = column(2);
	const step = invocation("s");
	const shown = shownBuffer("end", "bins", ["column", "result"]);
	const nodes: TestNode[] = [
		...bufferZone(size, [{ id: "bins", type: "u32", buffer: "add" }], 2),
		{ id: "base", type: "image", data: { asset: "base" } },
		{ id: "sample", type: "sample-texture" },
		{ id: "red", type: "separate-vector" },
		{ id: "bin", type: "to-uint" },
		{ id: "one", type: "declare", data: { types: { declare: "u32" }, values: { x: 1 } } },
		{
			id: "start",
			type: "simulation-input",
			data: { pairedOutput: "end", values: { "length:bins": 2 } },
		},
		{ id: "end", type: "simulation-output", data: { items: [BINS] } },
		...stepZone("s", 2),
		...step.nodes,
		{ id: "held", type: "read-buffer" },
		{ id: "made", type: "read-buffer" },
		{ id: "sum", type: "add" },
		{ id: "time", type: "time" },
		number("after", 1),
		{ id: "late", type: "compare", data: { settings: { op: ">=" } } },
		...frame.nodes,
		...shown.nodes,
	];
	const links: TestLink[] = [
		["base", "texture", "sample", "texture"],
		["zin", "uv", "sample", "uv"],
		["sample", "color", "red", "v"],
		["red", "x", "bin", "e"],
		["bin", "result", "zout", "index:bins"],
		["one", "value", "zout", "bins"],
		...step.links,
		["start", "bins", "held", "buffer"],
		["sx", "result", "held", "index"],
		["zout", "bins", "made", "buffer"],
		["sx", "result", "made", "index"],
		["held", "value", "sum", "operands"],
		["made", "value", "sum", "operands"],
		["sum", "result", "sout", "out"],
		["sx", "result", "sout", "index:out"],
		["sout", "out", "end", "bins"],
		["time", "seconds", "late", "a"],
		["after", "value", "late", "b"],
		["late", "result", "end", "skip"],
		...frame.links,
		...shown.links,
	];
	const times = (n: number) => [208 * n, 48 * n];
	return stateFixture(
		"compute-state-buffer-histogram",
		"An image of 208 black and 48 white texels counted into two bins, added every frame to what a Simulation's buffer holds. A frame drawn again adds nothing, frame 0 starts again from an unlinked initial value of zeros, and a skipped step keeps what it holds.",
		2,
		frames([
			[0, 0],
			[1, 0],
			[2, 0],
			[2, 0],
			[0, 0],
			[1, 0],
			[2, 1],
		]),
		[times(1), times(2), times(3), times(3), times(1), times(2), times(2)],
		graph(nodes, links, [base.asset]),
		new Map([["assets/images/base.png", base.bytes]]),
	);
}

/**
 * A Repeat Passes prefix sum of 1 to 100, each iteration adding the element
 * `2^iteration` behind; the iterations are the time in seconds.
 */
function statePrefixSumFixture(): Fixture {
	const length = 100;
	const initial = invocation("i");
	const step = invocation("s");
	const shown = shownBuffer("end", "bins", ["at", "result"]);
	const frame = column(4);
	const nodes: TestNode[] = [
		...stepZone("i", length),
		...initial.nodes,
		{ id: "one", type: "declare", data: { types: { declare: "u32" }, values: { x: 1 } } },
		{ id: "counted", type: "add" },
		{ id: "time", type: "time" },
		{ id: "iterations", type: "to-int" },
		{ id: "start", type: "pass-repeat-input", data: { pairedOutput: "end" } },
		{
			id: "end",
			type: "pass-repeat-output",
			data: { items: [BINS], values: { "length:bins": length } },
		},
		...stepZone("s", length),
		...step.nodes,
		{ id: "at_iteration", type: "to-float" },
		number("two", 2),
		{ id: "pow", type: "pow" },
		{ id: "round", type: "round" },
		{ id: "behind", type: "to-uint" },
		{ id: "own", type: "read-buffer" },
		{ id: "index", type: "sub" },
		{ id: "other", type: "read-buffer" },
		{ id: "first", type: "compare", data: { settings: { op: "<" } } },
		{ id: "zero", type: "declare", data: { types: { declare: "u32" }, values: { x: 0 } } },
		{ id: "added", type: "switch" },
		{ id: "sum", type: "add" },
		...frame.nodes,
		number("spread", 33),
		{ id: "wide_at", type: "mul" },
		{ id: "at", type: "to-uint" },
		...shown.nodes,
	];
	const links: TestLink[] = [
		...initial.links,
		["ix", "result", "counted", "operands"],
		["one", "value", "counted", "operands"],
		["counted", "result", "iout", "out"],
		["ix", "result", "iout", "index:out"],
		["iout", "out", "start", "bins"],
		["time", "seconds", "iterations", "e"],
		["iterations", "result", "start", "iterations"],
		...step.links,
		["start", "iteration", "at_iteration", "e"],
		["two", "value", "pow", "e1"],
		["at_iteration", "result", "pow", "e2"],
		["pow", "result", "round", "e"],
		["round", "result", "behind", "e"],
		["start", "bins", "own", "buffer"],
		["sx", "result", "own", "index"],
		["sx", "result", "index", "a"],
		["behind", "result", "index", "b"],
		["start", "bins", "other", "buffer"],
		["index", "result", "other", "index"],
		["sx", "result", "first", "a"],
		["behind", "result", "first", "b"],
		["first", "result", "added", "condition"],
		["other", "value", "added", "false"],
		["zero", "value", "added", "true"],
		["own", "value", "sum", "operands"],
		["added", "result", "sum", "operands"],
		["sum", "result", "sout", "out"],
		["sx", "result", "sout", "index:out"],
		["sout", "out", "end", "bins"],
		...frame.links,
		["column", "result", "wide_at", "operands"],
		["spread", "value", "wide_at", "operands"],
		["wide_at", "result", "at", "e"],
		...shown.links,
	];
	const seconds = [0, 1, 2, 3, 7];
	const sums = (iterations: number) =>
		[0, 33, 66, 99].map((i) => {
			let sum = 0;
			for (let j = Math.max(0, i - 2 ** iterations + 1); j <= i; j++) sum += j + 1;
			return sum;
		});
	return stateFixture(
		"compute-state-buffer-prefix-sum",
		"A buffer of 100 elements counting from 1, summed by Repeat Passes: each iteration adds the element 2 to the power of the iteration behind. The frames run 0, 1, 2, 3 and 7 iterations, and read elements 0, 33, 66 and 99; after 7 each is the whole prefix sum.",
		4,
		frames(seconds.map((time, frame) => [frame, time])),
		seconds.map(sums),
		graph(nodes, links),
	);
}

/**
 * A Simulation adding one to each element every frame, from an initial buffer of
 * 1 to 4, at a length that is the time in seconds.
 */
function stateLengthFixture(): Fixture {
	const initial = invocation("i");
	const step = invocation("s");
	const frame = column(8);
	const shown = shownBuffer("end", "bins", ["column", "result"]);
	const nodes: TestNode[] = [
		...stepZone("i", 4),
		...initial.nodes,
		{ id: "one", type: "declare", data: { types: { declare: "u32" }, values: { x: 1 } } },
		{ id: "counted", type: "add" },
		{ id: "time", type: "time" },
		{ id: "seconds", type: "to-uint" },
		{ id: "start", type: "simulation-input", data: { pairedOutput: "end" } },
		{ id: "end", type: "simulation-output", data: { items: [BINS] } },
		...stepZone("s", null),
		...step.nodes,
		{ id: "held", type: "read-buffer" },
		{ id: "sum", type: "add" },
		...frame.nodes,
		...shown.nodes,
	];
	const links: TestLink[] = [
		...initial.links,
		["ix", "result", "counted", "operands"],
		["one", "value", "counted", "operands"],
		["counted", "result", "iout", "out"],
		["ix", "result", "iout", "index:out"],
		["iout", "out", "start", "bins"],
		["time", "seconds", "seconds", "e"],
		["seconds", "result", "start", "length:bins"],
		["seconds", "result", "sout", "length:out"],
		...step.links,
		["start", "bins", "held", "buffer"],
		["sx", "result", "held", "index"],
		["held", "value", "sum", "operands"],
		["one", "value", "sum", "operands"],
		["sum", "result", "sout", "out"],
		["sx", "result", "sout", "index:out"],
		["sout", "out", "end", "bins"],
		...frame.links,
		...shown.links,
	];
	return stateFixture(
		"compute-state-buffer-length",
		"A Simulation adding one to each element of its buffer every frame, its length the time in seconds: 4, then 8. It starts as 1 to 4 copied from a buffer of four, the rest zeros, and a changed length starts it again. The frame reads eight elements, past the end as the last.",
		8,
		frames([
			[0, 4],
			[1, 4],
			[2, 4],
			[3, 8],
			[4, 8],
		]),
		[
			[2, 3, 4, 5, 5, 5, 5, 5],
			[3, 4, 5, 6, 6, 6, 6, 6],
			[4, 5, 6, 7, 7, 7, 7, 7],
			[2, 3, 4, 5, 1, 1, 1, 1],
			[3, 4, 5, 6, 2, 2, 2, 2],
		],
		graph(nodes, links),
	);
}

function bufferFixtures(): Fixture[] {
	return [
		histogramFixture(),
		bufferRangeFixture(),
		bufferExtremesFixture(),
		stateHistogramFixture(),
		statePrefixSumFixture(),
		stateLengthFixture(),
	];
}

const PIXEL = { abs: 0.002, rel: 0 };

/** Channels of 0 or 255, which linear light keeps: a pattern, its left, its lower rows. */
const PATTERN: Paint = (x, y) => [
	(x * 7 + y * 5) % 3 === 0 ? 255 : 0,
	x < 5 ? 255 : 0,
	y >= 3 ? 255 : 0,
	255,
];

type Reduction = "Sum" | "Mean" | "Minimum" | "Maximum";
const REDUCTIONS: Reduction[] = ["Sum", "Mean", "Minimum", "Maximum"];

/** The pattern's texels from `from` up to `to`, reduced channel by channel. */
function reducedPattern(operation: Reduction, from: [number, number], to: [number, number]): Rgba {
	const texels: number[][] = [];
	for (let y = from[1]; y < to[1]; y++) {
		for (let x = from[0]; x < to[0]; x++) texels.push(PATTERN(x, y).map((c) => c / 255));
	}
	const channel = (c: number): number => {
		const values = texels.map((texel) => texel[c] ?? 0);
		if (operation === "Minimum") return Math.min(...values);
		if (operation === "Maximum") return Math.max(...values);
		const sum = values.reduce((total, value) => total + value, 0);
		return operation === "Sum" ? sum : sum / values.length;
	};
	return [channel(0), channel(1), channel(2), channel(3)];
}

/** Reduce Texture over an image whose sides aren't multiples of the block, a canvas pixel per block. */
function reduceTextureFixture(operation: Reduction): Fixture {
	const group = "std-reduce-texture";
	const image: Size = { width: 10, height: 6 };
	const block = 4;
	const size: Size = { width: 3, height: 2 };
	const source = painted("source", image, PATTERN);
	const pixels: Pixel[] = [];
	for (let y = 0; y < size.height; y++) {
		for (let x = 0; x < size.width; x++) {
			const to: [number, number] = [
				Math.min((x + 1) * block, image.width),
				Math.min((y + 1) * block, image.height),
			];
			pixels.push(rgbaPixel(x, y, reducedPattern(operation, [x * block, y * block], to)));
		}
	}
	return {
		name: `compute-reduce-texture-${operation.toLowerCase()}`,
		model: graph(
			[
				{ id: "source", type: "image", data: { asset: "source" } },
				{
					id: "reduce",
					type: "node-group",
					group,
					data: {
						values: {
							[socket(group, "inputs", "Operation")]: REDUCTIONS.indexOf(operation),
							[socket(group, "inputs", "Block Size")]: block,
						},
					},
				},
				{ id: "uv", type: "uv" },
				{ id: "sample", type: "sample-texture" },
			],
			[
				["source", "texture", "reduce", socket(group, "inputs", "Texture")],
				["reduce", socket(group, "outputs", "Texture"), "sample", "texture"],
				["uv", "uv", "sample", "uv"],
				["sample", "color", "out", "color"],
			],
			[source.asset],
		),
		expect: {
			description: `Reduce Texture's ${operation.toLowerCase()} of each 4 by 4 block of a 10 by 6 image, a pixel per block: the blocks at the right and the bottom are partial, and only their own texels count.`,
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			backends: COMPUTE_BACKENDS,
			checks: [{ kind: "pixels", tolerance: PIXEL, pixels }],
		},
		files: new Map([["assets/images/source.png", source.bytes]]),
	};
}

/** An output of Texture Statistics over an image that takes two reductions. */
function textureStatisticsFixture(output: Exclude<Reduction, "Sum">): Fixture {
	const group = "std-texture-statistics";
	const image: Size = { width: 40, height: 18 };
	const size: Size = { width: 2, height: 2 };
	const source = painted("source", image, PATTERN);
	const expected = reducedPattern(output, [0, 0], [image.width, image.height]);
	return {
		name: `compute-texture-statistics-${output.toLowerCase()}`,
		model: graph(
			[
				{ id: "source", type: "image", data: { asset: "source" } },
				{ id: "statistics", type: "node-group", group },
			],
			[
				["source", "texture", "statistics", socket(group, "inputs", "Texture")],
				["statistics", socket(group, "outputs", output), "out", "color"],
			],
			[source.asset],
		),
		expect: {
			description: `Texture Statistics' ${output.toLowerCase()} of a 40 by 18 image, the same at every pixel.`,
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			backends: COMPUTE_BACKENDS,
			checks: [
				{
					kind: "pixels",
					tolerance: PIXEL,
					pixels: [rgbaPixel(0, 0, expected), rgbaPixel(1, 1, expected)],
				},
			],
		},
		files: new Map([["assets/images/source.png", source.bytes]]),
	};
}

/**
 * Workgroup Reduce over the local indices of a 4 by 4 workgroup, keyed by the
 * index modulo 8: the greatest key, 7, is first at invocation 7.
 */
function workgroupReduceFixture(operation: "Sum" | "Argmax", value: number, key: number): Fixture {
	const group = "std-workgroup-reduce";
	const size: Size = { width: 4, height: 4 };
	const operations = ["Sum", "Minimum", "Maximum", "Argmin", "Argmax"];
	const pixels: Pixel[] = [];
	for (let y = 0; y < 4; y++) {
		for (let x = 0; x < 4; x++) {
			const own = (y * 4 + x) % 8;
			pixels.push(rgbaPixel(x, y, [value, operation === "Argmax" ? key : 0, own, 1]));
		}
	}
	const nodes: TestNode[] = [
		{ id: "zin", type: "compute-input", data: { pairedOutput: "zout" } },
		{
			id: "zout",
			type: "compute-output",
			data: {
				items: [ZONE_ITEM],
				settings: { workgroupSize: "4x4", texelsPerWorkgroup: "4x4" },
			},
		},
		{ id: "inv", type: "invocation" },
		{ id: "own", type: "to-float" },
		{ id: "key", type: "mod", data: { values: { b: 8 } } },
		{
			id: "reduce",
			type: "node-group",
			group,
			data: {
				values: {
					[socket(group, "inputs", "Operation")]: operations.indexOf(operation),
				},
			},
		},
		{
			id: "pack",
			type: "declare",
			data: { types: { declare: "vec4f" }, values: { w: 1 } },
		},
		{ id: "uv", type: "uv" },
		{ id: "sample", type: "sample-texture" },
	];
	const links: TestLink[] = [
		["inv", "local_index", "own", "e"],
		["own", "result", "key", "a"],
		["own", "result", "reduce", socket(group, "inputs", "Value")],
		["key", "result", "reduce", socket(group, "inputs", "Key")],
		["reduce", socket(group, "outputs", "Value"), "pack", "x"],
		["key", "result", "pack", "z"],
		["pack", "value", "zout", "item"],
		["zout", "item", "sample", "texture"],
		["uv", "uv", "sample", "uv"],
		["sample", "color", "out", "color"],
	];
	if (operation === "Argmax") {
		links.push(["reduce", socket(group, "outputs", "Key"), "pack", "y"]);
	}
	return {
		name: `compute-workgroup-reduce-${operation.toLowerCase()}`,
		model: graph(nodes, links),
		expect: {
			description:
				operation === "Sum"
					? "Workgroup Reduce sums the local indices of a 4 by 4 workgroup: every texel's red is 120, and its blue its own index modulo 8."
					: "Workgroup Reduce keeps the value with the greatest key in a 4 by 4 workgroup, the key being the index modulo 8: every texel's red and green are 7, the first index with that key and the key, and its blue its own key.",
			size,
			format: FORMAT,
			frames: [{ time: 0, delta: 1 / 60, frame: 0 }],
			backends: COMPUTE_BACKENDS,
			checks: [{ kind: "pixels", tolerance: { abs: 0.002, rel: 0.001 }, pixels }],
		},
	};
}

function computeGroupFixtures(): Fixture[] {
	return [
		...REDUCTIONS.map(reduceTextureFixture),
		textureStatisticsFixture("Mean"),
		textureStatisticsFixture("Minimum"),
		textureStatisticsFixture("Maximum"),
		workgroupReduceFixture("Sum", 120, 0),
		workgroupReduceFixture("Argmax", 7, 7),
	];
}

// Custom WGSL

/**
 * An image read through a Custom WGSL node: its body samples the texture input by
 * its label with `nearest_clamp`, and inverts the colour through a helper its
 * module declares. Each pixel's UV is its centre, so each reads its own texel.
 */
function customWgslTextureFixture(): Fixture {
	const size: Size = { width: 4, height: 4 };
	const base = painted("base", size, SWITCHED);
	const nodes: TestNode[] = [
		{ id: "base", type: "image", data: { asset: "base" } },
		{ id: "uv", type: "uv" },
		{
			id: "invert",
			type: "custom-wgsl",
			data: {
				module: "fn invert(c: vec3f) -> vec3f {\n\treturn vec3f(1.0) - c;\n}",
				code: "let c = textureSampleLevel(image, nearest_clamp, vec2f(uv.x, 1.0 - uv.y), 0.0).rgb;\ncolor = vec4f(invert(c), 1.0);",
				sockets: {
					inputs: [
						{ id: "uv", label: "uv", type: "vec2f" },
						{ id: "image", label: "image", type: "texture" },
					],
					outputs: [{ id: "color", label: "color", type: "vec4f" }],
				},
			},
		},
	];
	return {
		name: "feature-custom-wgsl-module-texture",
		model: graph(
			nodes,
			[
				["uv", "uv", "invert", "uv"],
				["base", "texture", "invert", "image"],
				["invert", "color", "out", "color"],
			],
			[base.asset],
		),
		expect: {
			description:
				"A 4 by 4 image read through a Custom WGSL node whose texture input is sampled by its label with nearest_clamp, and whose module's helper inverts the colour: each colour channel becomes one minus its value, alpha kept.",
			size,
			format: FORMAT,
			checks: [
				{
					kind: "pixels",
					tolerance: { abs: 0.002, rel: 0 },
					pixels: invertedAt(SWITCHED, INVERTED_POINTS),
				},
			],
		},
		files: new Map([["assets/images/base.png", base.bytes]]),
	};
}

// Pixel Sort

/** How a Pixel Sort case orders its image's pixels. Rings and spirals keep the default centre. */
type PixelSortShape =
	| { kind: "straight"; angle: number }
	| { kind: "rings"; angle: number }
	| { kind: "spiral"; pitch: number; arms: number }
	| { kind: "field"; lines: number };

/** A Pixel Sort case: its image's size and the key range it sorts. */
type PixelSortCase = {
	shape: PixelSortShape;
	width: number;
	height: number;
	/** The sort key is the sRGB-encoded grey. */
	range: [number, number];
	maxLength?: number;
	/** Selects by a mask texture, white at these pixels, instead of by the key range. */
	mask?: (x: number, y: number) => boolean;
};

/** Grey bytes of the test image: 11 levels, so spans have ties and real order. */
function pixelSortByte(x: number, y: number): number {
	return Math.round((255 * ((x * 7 + y * 5) % 11)) / 11);
}

/**
 * The field image's bytes. Read as linear values, x puts each pair of rows on a line of its own
 * out of three, and y scrambles the places along it.
 */
function pixelSortFieldBytes(x: number, y: number): [number, number] {
	const byte = (linear: number) => Math.round(255 * linearToSrgb(linear));
	return [byte((Math.floor(y / 2) + 0.5) / 3), byte((((x * 4) % 9) + 0.5) / 9)];
}

/** The sequence's elements: a pixel, and whether it starts a span. */
type PixelSortElement = [x: number, y: number, starts: boolean];

/** Angle's lines, each in order. They shear by tan(angle) in 16.16 fixed point. */
function pixelSortStraight(angle: number, width: number, height: number): PixelSortElement[][] {
	const folded = ((angle % 180) + 180) % 180;
	const signed = folded > 90 ? folded - 180 : folded;
	if (Math.abs(signed) === 90) {
		return Array.from({ length: width }, (_, x) =>
			Array.from({ length: height }, (_, y): PixelSortElement => [x, y, y === 0]),
		);
	}
	const slope = Math.floor(Math.tan((signed * Math.PI) / 180) * 65536 + 0.5);
	return Array.from({ length: height }, (_, line) => {
		let previous: number | null = null;
		return Array.from({ length: width }, (_, x): PixelSortElement => {
			const shifted = line + Math.floor((x * slope) / 65536);
			const period = Math.floor(shifted / height);
			const starts = previous !== period;
			previous = period;
			return [x, ((shifted % height) + height) % height, starts];
		});
	});
}

/**
 * Where rings, a spiral or a field put each pixel: its line, and its order among the pixels of
 * that line. Refuses a size where a pixel is within rounding of another ring, winding or line.
 */
function pixelSortKey(
	shape: Exclude<PixelSortShape, { kind: "straight" }>,
	{ width, height }: Size,
	x: number,
	y: number,
): { line: number; order: number } {
	const whole = (v: number) => {
		if (Math.abs(v - Math.round(v)) < 1e-3) {
			throw new Error(`Pixel Sort fixture: pixel ${String(x)},${String(y)} is at a boundary`);
		}
		return Math.floor(v);
	};
	if (shape.kind === "field") {
		const [u, v] = pixelSortFieldBytes(x, y);
		return {
			line: Math.min(whole(srgbToLinear(u / 255) * shape.lines), shape.lines - 1),
			order: Math.floor(srgbToLinear(v / 255) * 65535 + 0.5),
		};
	}
	const px = x + 0.5 - width / 2;
	const py = height / 2 - (y + 0.5);
	const distance = Math.hypot(px, py);
	const angle = shape.kind === "rings" ? shape.angle : 0;
	// Clockwise from the angle, in turns.
	const full = -(Math.atan2(py, distance === 0 ? 1 : px) / (2 * Math.PI) + angle / 360);
	const turn = full - Math.floor(full);
	const place = Math.min(Math.floor(turn * 65536), 65535);
	if (shape.kind === "rings") return { line: whole(distance + 0.5), order: place };
	const arms = shape.arms;
	const winding = whole(arms * (distance / Math.max(shape.pitch, arms) - turn) + 0.5);
	const arm = ((-winding % arms) + arms) % arms;
	// A spiral's line is its arm, ordered outwards by winding and then by angle.
	return { line: arm, order: ((winding + arm) / arms) * 65536 + place };
}

/** The sequence a shape gives, as runs that no span crosses. */
function pixelSortSequence(sort: PixelSortCase): PixelSortElement[][] {
	const { shape, width, height } = sort;
	if (shape.kind === "straight") return pixelSortStraight(shape.angle, width, height);
	const pixels = Array.from({ length: width * height }, (_, i) => {
		const x = i % width;
		const y = Math.floor(i / width);
		return { x, y, ...pixelSortKey(shape, sort, x, y) };
	}).sort((a, b) => a.line - b.line || a.order - b.order);
	// Rings are a pixel apart: pixels further apart than a band allows aren't neighbours.
	const band = shape.kind === "spiral" ? Math.max(shape.pitch, shape.arms) / shape.arms : 1;
	return [
		pixels.map(({ x, y, line }, i): PixelSortElement => {
			const before = pixels[i - 1];
			const starts =
				before?.line !== line ||
				(shape.kind !== "field" &&
					(x - before.x) ** 2 + (y - before.y) ** 2 > (band + 4) ** 2);
			return [x, y, starts];
		}),
	];
}

/** The longest span in elements: the maximum length is in bands of the shape. */
function pixelSortCap({ shape, maxLength }: PixelSortCase): number {
	if (maxLength === undefined) return Infinity;
	const band = shape.kind === "spiral" ? Math.max(shape.pitch, shape.arms) / shape.arms : 1;
	return Math.max(Math.round(maxLength * band), 1);
}

/** The output the sort should draw: each span of selected pixels sorted by ascending key. */
function pixelSortExpected(sort: PixelSortCase): Pixel[] {
	const { width, height, range, mask } = sort;
	const cap = pixelSortCap(sort);
	const key = (x: number, y: number) => pixelSortByte(x, y) / 255;
	const out = Array.from({ length: width * height }, (_, i) =>
		key(i % width, Math.floor(i / width)),
	);
	const spans: number[][] = [];
	let span: number[] = [];
	const close = () => {
		if (span.length > 0) spans.push(span);
		span = [];
	};
	for (const line of pixelSortSequence(sort)) {
		for (const [x, y, starts] of line) {
			if (starts || span.length === cap) close();
			const k = key(x, y);
			const selected = mask ? mask(x, y) : k >= range[0] && k <= range[1];
			if (selected) span.push(y * width + x);
			else close();
		}
		close();
	}
	for (const positions of spans) {
		const sorted = positions.map((i) => out[i] ?? 0).sort((a, b) => a - b);
		positions.forEach((position, n) => {
			out[position] = sorted[n] ?? 0;
		});
	}
	return out.map((k, i) => {
		const linear = srgbToLinear(k);
		return rgbaPixel(i % width, Math.floor(i / width), [linear, linear, linear, 1]);
	});
}

/** An 8-bit opaque image of `colour` at each pixel, as the asset `id`. */
function pixelSortImage(
	id: string,
	size: Size,
	colour: (x: number, y: number) => [number, number, number],
) {
	const bytes = encodePng(
		size.width,
		size.height,
		Uint8ClampedArray.from(
			Array.from({ length: size.width * size.height }, (_, i) => [
				...colour(i % size.width, Math.floor(i / size.width)),
				255,
			]).flat(),
		),
	);
	return {
		node: { id, type: "image", data: { asset: id } },
		asset: imageAsset(id, size, bytes),
		file: [`assets/images/${id}.png`, bytes] as const,
	};
}

const PIXEL_SORT_GROUP = "std-pixel-sort";

const PIXEL_SORT_BACKENDS = {
	webgl2: "Compute passes need WebGPU: WebGL 2 has no compute, so this fixture runs on WebGPU alone.",
};

const pixelSortGrey = (x: number, y: number): [number, number, number] => {
	const b = pixelSortByte(x, y);
	return [b, b, b];
};

/** The values a shape sets on the node, by input label. */
function pixelSortInputs(shape: PixelSortShape): [string, number][] {
	switch (shape.kind) {
		case "straight":
			return [["Angle", shape.angle]];
		case "rings":
			return [
				["Shape", 1],
				["Angle", shape.angle],
			];
		case "spiral":
			return [
				["Shape", 2],
				["Pitch", shape.pitch],
				["Arms", shape.arms],
			];
		case "field":
			return [
				["Shape", 3],
				["Lines", shape.lines],
			];
	}
}

/** The image is painted 8-bit grey, the sort reads it as linear, and the output is checked in linear. */
function pixelSortFixture(name: string, sort: PixelSortCase, what: string): Fixture {
	const { shape, width, height, range, maxLength, mask } = sort;
	const size = { width, height };
	const image = pixelSortImage("image", size, pixelSortGrey);
	const extra = [];
	if (shape.kind === "field") {
		extra.push({
			input: "Field",
			...pixelSortImage("field", size, (x, y) => [...pixelSortFieldBytes(x, y), 0]),
		});
	}
	if (mask) {
		extra.push({
			input: "Mask",
			...pixelSortImage("mask", size, (x, y) => (mask(x, y) ? [255, 255, 255] : [0, 0, 0])),
		});
	}
	const values: [string, number][] = [
		...pixelSortInputs(shape),
		["Lower", range[0]],
		["Upper", range[1]],
	];
	if (maxLength !== undefined) values.push(["Max Length", maxLength]);
	if (mask) values.push(["Mask From", 1]);
	const group = PIXEL_SORT_GROUP;
	const model = graph(
		[
			image.node,
			...extra.map(({ node }) => node),
			{
				id: "sort",
				type: "node-group",
				group,
				data: {
					values: Object.fromEntries(
						values.map(([label, value]) => [socket(group, "inputs", label), value]),
					),
				},
			},
		],
		[
			["image", "texture", "sort", socket(group, "inputs", "Texture")],
			...extra.map(({ node, input }): [string, string, string, string] => [
				node.id,
				"texture",
				"sort",
				socket(group, "inputs", input),
			]),
			["sort", socket(group, "outputs", "Color"), "out", "color"],
		],
		[image.asset, ...extra.map(({ asset }) => asset)],
	);
	const described =
		shape.kind === "straight"
			? `at ${String(shape.angle)} degrees`
			: `along ${shape.kind} lines`;
	return {
		name,
		model,
		expect: {
			description: `Pixel Sort ${described} on a ${String(width)} by ${String(height)} grey image: ${what}`,
			size,
			format: FORMAT,
			backends: PIXEL_SORT_BACKENDS,
			checks: [
				{
					kind: "pixels",
					tolerance: { abs: 2e-3, rel: 0 },
					pixels: pixelSortExpected(sort),
				},
			],
		},
		files: new Map([image.file, ...extra.map(({ file }) => file)]),
	};
}

/**
 * The smoothed mask of an image larger than the canvas, which shows its bottom left at the
 * image's own pixels: a blur of `smoothing` pixels along each axis, the edges clamped.
 */
function pixelSortSmoothedMaskFixture(): Fixture {
	const size = { width: 9, height: 6 };
	const canvas = { width: 6, height: 4 };
	const smoothing = 1.5;
	const range: [number, number] = [0.2, 0.9];
	const taps = Array.from({ length: 2 * Math.ceil(smoothing) + 1 }, (_, i) => {
		const offset = i - Math.ceil(smoothing);
		const spread = 2 * (smoothing / 3) ** 2;
		const weight =
			Math.exp(-(offset ** 2) / spread) - Math.exp(-((smoothing + 1) ** 2) / spread);
		return { offset, weight: Math.max(weight, 0) };
	});
	const total = taps.reduce((sum, { weight }) => sum + weight, 0);
	const clamp = (v: number, length: number) => Math.min(Math.max(v, 0), length - 1);
	const blurred = (at: (x: number, y: number) => number, dx: number, dy: number) => {
		return (x: number, y: number) =>
			taps.reduce(
				(sum, { offset, weight }) =>
					sum +
					weight *
						at(clamp(x + offset * dx, size.width), clamp(y + offset * dy, size.height)),
				0,
			) / total;
	};
	const selected = (x: number, y: number) => {
		const key = pixelSortByte(x, y) / 255;
		return key >= range[0] && key <= range[1] ? 1 : 0;
	};
	const mask = blurred(blurred(selected, 1, 0), 0, 1);
	const image = pixelSortImage("image", size, pixelSortGrey);
	const group = PIXEL_SORT_GROUP;
	const model = graph(
		[
			image.node,
			{
				id: "sort",
				type: "node-group",
				group,
				data: {
					values: {
						[socket(group, "inputs", "Lower")]: range[0],
						[socket(group, "inputs", "Upper")]: range[1],
						[socket(group, "inputs", "Smoothing")]: smoothing,
					},
				},
			},
		],
		[
			["image", "texture", "sort", socket(group, "inputs", "Texture")],
			["sort", socket(group, "outputs", "Mask"), "out", "color"],
		],
		[image.asset],
	);
	return {
		name: "pixel-sort-smoothed-mask",
		model,
		expect: {
			description:
				"Pixel Sort's mask, smoothed, of a 9 by 6 image on a 6 by 4 canvas: the selection blurred by 1.5 of the image's pixels, read at the image's own pixels from its bottom left.",
			size: canvas,
			format: FORMAT,
			backends: PIXEL_SORT_BACKENDS,
			checks: [
				{
					kind: "pixels",
					tolerance: { abs: 2e-3, rel: 0 },
					pixels: Array.from({ length: canvas.width * canvas.height }, (_, i) => {
						const x = i % canvas.width;
						const y = Math.floor(i / canvas.width);
						const value = mask(x, y + size.height - canvas.height);
						return rgbaPixel(x, y, [value, value, value, 1]);
					}),
				},
			],
		},
		files: new Map([image.file]),
	};
}

function pixelSortFixtures(): Fixture[] {
	const shapes = [0, 90, 30].map((angle) =>
		pixelSortFixture(
			`pixel-sort-${String(angle)}`,
			{ shape: { kind: "straight", angle }, width: 9, height: 6, range: [0.2, 0.9] },
			"each span of selected pixels comes out in ascending order and the rest stay put.",
		),
	);
	// Lines of 600 pixels take 1024 elements: their sort merges runs twice, from 256 up.
	const merged = pixelSortFixture(
		"pixel-sort-long-lines",
		{ shape: { kind: "straight", angle: 0 }, width: 600, height: 2, range: [0, 1] },
		"every pixel is selected, so each line is one span and comes out in ascending order.",
	);
	const rings: PixelSortCase = {
		shape: { kind: "rings", angle: 35 },
		width: 9,
		height: 7,
		range: [0.2, 0.9],
	};
	const curved = [
		pixelSortFixture(
			"pixel-sort-rings",
			rings,
			"rings around the centre are sorted clockwise from the angle.",
		),
		pixelSortFixture(
			"pixel-sort-spiral",
			{
				shape: { kind: "spiral", pitch: 4, arms: 2 },
				width: 12,
				height: 9,
				range: [0.2, 0.9],
				maxLength: 3,
			},
			"two arms wind outwards, their spans cut at 3 bands of 2 pixels.",
		),
		pixelSortFixture(
			"pixel-sort-field",
			{ shape: { kind: "field", lines: 3 }, width: 9, height: 6, range: [0.2, 0.9] },
			"a field texture gives each pixel one of 3 lines and its place along it.",
		),
		pixelSortFixture(
			"pixel-sort-rings-mask",
			{ ...rings, mask: (x, y) => (x * 3 + y * 5) % 7 < 5 },
			"a mask texture selects the pixels.",
		),
	];
	return [...shapes, merged, ...curved, pixelSortSmoothedMaskFixture()];
}

/** A Custom Compute node with its default kernel and nothing set: an image inverted at its own size. */
function customComputeInvertFixture(): Fixture {
	const size: Size = { width: 4, height: 4 };
	const base = painted("base", size, SWITCHED);
	return {
		name: "feature-custom-compute-invert",
		model: graph(
			[
				{ id: "base", type: "image", data: { asset: "base" } },
				{ id: "kernel", type: "custom-compute" },
				{ id: "read", type: "sample-texture" },
			],
			[
				["base", "texture", "kernel", "image"],
				["kernel", "color", "read", "texture"],
				["read", "color", "out", "color"],
			],
			[base.asset],
		),
		expect: {
			description:
				"A 4 by 4 image inverted by the default kernel of a Custom Compute node, whose output takes the size of its image: each colour channel becomes one minus its value.",
			size,
			format: FORMAT,
			backends: COMPUTE_BACKENDS,
			checks: [
				{
					kind: "pixels",
					tolerance: { abs: 0.002, rel: 0 },
					pixels: invertedAt(SWITCHED, INVERTED_POINTS),
				},
			],
		},
		files: new Map([["assets/images/base.png", base.bytes]]),
	};
}

/** The block average of `computeBlockAverageFixture`, by a kernel with workgroup memory of its own. */
function customComputeAverageFixture(): Fixture {
	const nodes: TestNode[] = [
		{ id: "base", type: "image", data: { asset: "base" } },
		{
			id: "kernel",
			type: "custom-compute",
			data: {
				module: "var<workgroup> tile: array<vec4f, 64>;",
				code: "tile[lindex] = textureLoad(image, texel, 0);\nworkgroupBarrier();\nvar sum = vec4f(0.0);\nfor (var i = 0u; i < 64u; i++) {\n\tsum += tile[i];\n}\ncolor = sum / 64.0;",
			},
		},
		{ id: "sample", type: "sample-texture" },
	];
	return blockAverageFixture(
		"feature-custom-compute-block-average",
		"Each 8 by 8 block of a 16 by 16 image is its mean in a Custom Compute node: its module declares workgroup memory, each invocation keeps its texel there, and after a barrier each sums the block.",
		nodes,
		[
			["base", "texture", "kernel", "image"],
			["kernel", "color", "sample", "texture"],
			["sample", "color", "out", "color"],
		],
	);
}

/** A buffer item of a Custom Compute node or a compute zone, named `id`. */
function bufferItem(id: string, buffer: "write" | "add" = "write") {
	return { id, label: id, type: "u32" as const, buffer };
}

/** A Custom Compute node of buffer outputs only, covering `domain` texels. */
function bufferKernel(
	id: string,
	domain: Size,
	items: ReturnType<typeof bufferItem>[],
	length: number,
	code: string,
	inputs: { id: string; type: "texture" | "buffer<u32>" }[],
): TestNode {
	return {
		id,
		type: "custom-compute",
		data: {
			code,
			items,
			sockets: { inputs: inputs.map((i) => ({ ...i, label: i.id })), outputs: [] },
			values: {
				domain_size: { x: domain.width, y: domain.height },
				...Object.fromEntries(items.map((i) => [`length:${i.id}`, length])),
			},
		},
	};
}

/** The same histogram by a kernel and by a compute zone, red and green. */
function customComputeHistogramFixture(): Fixture {
	const size = { width: 16, height: 16 };
	const base = painted("base", size, (x) => (x < 3 ? WHITE : BLACK));
	const frame = column(2);
	const nodes: TestNode[] = [
		...bufferZone(size, [{ id: "bins", type: "u32", buffer: "add" }], 2),
		{ id: "base", type: "image", data: { asset: "base" } },
		{ id: "sample", type: "sample-texture" },
		{ id: "red", type: "separate-vector" },
		{ id: "bin", type: "to-uint" },
		{ id: "one", type: "declare", data: { types: { declare: "u32" }, values: { x: 1 } } },
		bufferKernel(
			"kernel",
			size,
			[bufferItem("counts", "add")],
			2,
			"if (all(texel < size)) {\n\tatomicAdd(&counts[u32(textureLoad(image, texel, 0).r)], 1u);\n}",
			[{ id: "image", type: "texture" }],
		),
		...frame.nodes,
		{ id: "kernel_read", type: "read-buffer" },
		{ id: "zone_read", type: "read-buffer" },
		{ id: "kernel_count", type: "to-float" },
		{ id: "zone_count", type: "to-float" },
		{ id: "both", type: "declare", data: { types: { declare: "vec3f" } } },
	];
	const links: TestLink[] = [
		["base", "texture", "sample", "texture"],
		["zin", "uv", "sample", "uv"],
		["sample", "color", "red", "v"],
		["red", "x", "bin", "e"],
		["bin", "result", "zout", "index:bins"],
		["one", "value", "zout", "bins"],
		["base", "texture", "kernel", "image"],
		...frame.links,
		["kernel", "counts", "kernel_read", "buffer"],
		["column", "result", "kernel_read", "index"],
		["zout", "bins", "zone_read", "buffer"],
		["column", "result", "zone_read", "index"],
		["kernel_read", "value", "kernel_count", "e"],
		["zone_read", "value", "zone_count", "e"],
		["kernel_count", "result", "both", "x"],
		["zone_count", "result", "both", "y"],
		["both", "value", "out", "color"],
	];
	return bufferFixture(
		"feature-custom-compute-histogram",
		"A 16 by 16 image, white in three columns, counted into two bins by atomic add by a Custom Compute node and by a compute zone. The kernel's count is red and the zone's green: 208 black texels on the left, 48 white on the right.",
		2,
		[208, 48].map((count, x) => pixel(x, 0, count, count)),
		graph(nodes, links, [base.asset]),
		new Map([["assets/images/base.png", base.bytes]]),
	);
}

/** A compute zone's buffer `numbers` holding 0 to `length - 1`. */
function numberZone(length: number): { nodes: TestNode[]; links: TestLink[] } {
	const at = invocation("z");
	return {
		nodes: [
			...bufferZone(
				{ width: length, height: 1 },
				[{ id: "numbers", type: "u32", buffer: "write" }],
				length,
			),
			...at.nodes,
		],
		links: [
			...at.links,
			["zx", "result", "zout", "numbers"],
			["zx", "result", "zout", "index:numbers"],
		],
	};
}

/** A kernel packing what passes into slots claimed by atomic add, and one summing them. */
function customComputePackFixture(): Fixture {
	const length = 64;
	const numbers = numberZone(length);
	const frame = column(2);
	const domain = { width: length, height: 1 };
	const nodes: TestNode[] = [
		...numbers.nodes,
		bufferKernel(
			"pack",
			domain,
			[bufferItem("packed"), bufferItem("kept", "add")],
			length,
			"if (all(texel < size) && numbers[texel.x] % 3u == 0u) {\n\tlet slot = atomicAdd(&kept[0], 1u);\n\tpacked[slot] = numbers[texel.x];\n}",
			[{ id: "numbers", type: "buffer<u32>" }],
		),
		bufferKernel(
			"total",
			domain,
			[bufferItem("result", "add")],
			2,
			"if (all(texel < size)) {\n\tif (texel.x < kept[0]) {\n\t\tatomicAdd(&result[1], packed[texel.x]);\n\t}\n\tif (texel.x == 0u) {\n\t\tatomicAdd(&result[0], kept[0]);\n\t}\n}",
			[
				{ id: "packed", type: "buffer<u32>" },
				{ id: "kept", type: "buffer<u32>" },
			],
		),
		...frame.nodes,
		{ id: "read", type: "read-buffer" },
		{ id: "count", type: "to-float" },
	];
	const links: TestLink[] = [
		...numbers.links,
		["zout", "numbers", "pack", "numbers"],
		["pack", "packed", "total", "packed"],
		["pack", "kept", "total", "kept"],
		...frame.links,
		["total", "result", "read", "buffer"],
		["column", "result", "read", "index"],
		["read", "value", "count", "e"],
		["count", "result", "out", "color"],
	];
	return bufferFixture(
		"feature-custom-compute-pack",
		"A Custom Compute node packs the multiples of 3 among 0 to 63 into a buffer, each claiming its slot with the value atomicAdd returns, and another sums the slots claimed. Whatever the order of the slots, 22 are claimed (left) and they add up to 693 (right).",
		2,
		[22, 693].map((value, x) => pixel(x, 0, value)),
		graph(nodes, links),
	);
}

/** A kernel drawing a texture from a buffer a compute zone wrote, through its module code. */
function customComputeZoneBufferFixture(): Fixture {
	const numbers = numberZone(4);
	const nodes: TestNode[] = [
		...numbers.nodes,
		{
			id: "kernel",
			type: "custom-compute",
			data: {
				module: "fn at(x: u32) -> f32 {\n\treturn f32(numbers[x]);\n}",
				code: "shade = vec4f(at(texel.x), f32(arrayLength(&numbers)), 0.0, 1.0);",
				items: [{ id: "shade", label: "shade", type: "vec4f", format: "rgba32float" }],
				sockets: {
					inputs: [{ id: "numbers", label: "numbers", type: "buffer<u32>" }],
					outputs: [],
				},
				values: {},
			},
		},
		{ id: "sample", type: "sample-texture" },
	];
	const links: TestLink[] = [
		...numbers.links,
		["zout", "numbers", "kernel", "numbers"],
		["kernel", "shade", "sample", "texture"],
		["sample", "color", "out", "color"],
	];
	return bufferFixture(
		"feature-custom-compute-zone-buffer",
		"A compute zone writes 0 to 3 into a buffer, which a Custom Compute node reads into a texture, red through a function of its module code and green its arrayLength.",
		4,
		[0, 1, 2, 3].map((red, x) => pixel(x, 0, red, 4)),
		graph(nodes, links),
	);
}

// Bokeh Blur

const BOKEH_SAMPLES = 8;

const sized = (width: number, height: number): Size => ({ width, height });

/** A float literal for a group text source. */
const lit = (x: number) => (Number.isInteger(x) ? `${String(x)}.0` : String(x));

/**
 * Coverage of each pixel by an aperture of `blades` blades (a disc at 0 blades is not
 * supported) of the given curvature and rotation, centred on `centre` in pixels, y down;
 * the aperture's y points up, as the group's does.
 */
function apertureCoverage(
	{ blades, curvature, rotation }: { blades: number; curvature: number; rotation: number },
	[rx, ry]: [number, number],
	inset: number,
	{ width, height }: Size,
	[cx, cy]: [number, number],
): number[] {
	const step = (2 * Math.PI) / blades;
	const edge = Math.cos(step / 2);
	const back = (1 - curvature) / Math.max(curvature, 0.001);
	const first = (rotation * Math.PI) / 180 + Math.PI / 2 + step / 2;
	const mod = (v: number, m: number) => ((v % m) + m) % m;
	const inside = (X: number, Y: number) => {
		const phi = mod(Math.atan2(Y, X) - first + step / 2, step) - step / 2;
		const cp = Math.cos(phi);
		const limit =
			(inset * (2 * back * edge + 1)) /
			(back * cp + Math.sqrt(back * back * cp * cp + 2 * back * edge + 1));
		return Math.hypot(X, Y) <= limit;
	};
	const offsets = Array.from({ length: BOKEH_SAMPLES }, (_, s) => (s + 0.5) / BOKEH_SAMPLES);
	const out: number[] = [];
	for (let j = 0; j < height; j++) {
		for (let i = 0; i < width; i++) {
			let hits = 0;
			for (const u of offsets) {
				for (const v of offsets) {
					if (inside((i + u - cx) / rx, (cy - j - v) / ry)) hits++;
				}
			}
			out.push(hits / (BOKEH_SAMPLES * BOKEH_SAMPLES));
		}
	}
	return out;
}

function normalised(values: number[]): number[] {
	const total = values.reduce((sum, v) => sum + v, 0);
	return values.map((v) => v / total);
}

/** The centre of a canvas, a pixel's middle, as the point images put their dot. */
const centreOf = ({ width, height }: Size): [number, number] => [
	Math.floor(width / 2) + 0.5,
	Math.floor(height / 2) + 0.5,
];

function pointImage(id: string, size: Size): Painted {
	const [cx, cy] = centreOf(size).map((v) => Math.floor(v)) as [number, number];
	return painted(id, size, (x, y) =>
		x === cx && y === cy ? [255, 255, 255, 255] : [0, 0, 0, 255],
	);
}

/** A fixture of one body that blurs a point, drawing the premultiplied red it leaves. */
function bokehPointFixture(
	name: string,
	description: string,
	size: Size,
	call: string,
	kernel: number[],
	limits: ImageLimits,
): Fixture {
	return ditherFixture(
		name,
		description,
		size,
		`let blurred = bokeh_blur(image, ${call})
		out result = vec4f(blurred.x * blurred.w, 0.0, 0.0, 1.0)`,
		{
			images: [pointImage("image", size)],
			expected: [
				expectedImage(size, (x, y) => [kernel[y * size.width + x] ?? 0, 0, 0, 1]),
				limits,
			],
		},
	);
}

function pointFixtures(): Fixture[] {
	const curves = [
		{ label: "sharp", curvature: 0, rotation: 0 },
		{ label: "mid", curvature: 0.5, rotation: 17 },
		{ label: "round", curvature: 1, rotation: 0 },
	];
	const fixtures: Fixture[] = [];
	for (const blades of [3, 5, 6, 8]) {
		for (const { label, curvature, rotation } of curves) {
			for (const size of [blades % 2 === 0 ? sized(64, 40) : sized(40, 64)]) {
				const kernel = normalised(
					apertureCoverage(
						{ blades, curvature, rotation },
						[12, 12],
						1,
						size,
						centreOf(size),
					),
				);
				fixtures.push(
					bokehPointFixture(
						`bokeh-point-${String(blades)}-${label}-${String(size.width)}x${String(size.height)}`,
						`A point blurred by ${String(blades)} blades, ${label} curvature, rotated ${String(rotation)} degrees, 12 pixels, High, on a ${String(size.width)} by ${String(size.height)} canvas: the aperture's shape, normalised.`,
						size,
						`blade_count = ${String(blades)}, curvature = ${lit(curvature)}, rotation = ${lit(rotation)}, radius = ${lit(12 / size.height)}, quality = high, edges = transparent`,
						kernel,
						BOKEH_LIMITS.point,
					),
				);
			}
		}
	}
	const rim = sized(64, 64);
	const outer = apertureCoverage(
		{ blades: 5, curvature: 0.2, rotation: 0 },
		[20, 20],
		1,
		rim,
		centreOf(rim),
	);
	const inner = apertureCoverage(
		{ blades: 5, curvature: 0.2, rotation: 0 },
		[20, 20],
		0.85,
		rim,
		centreOf(rim),
	);
	fixtures.push(
		bokehPointFixture(
			"bokeh-point-rim",
			"A point blurred by 5 blades of curvature 0.2 with a rim of 3, High, 20 pixels across a 64 pixel canvas: the aperture's edge brightened, normalised.",
			rim,
			`blade_count = 5, curvature = 0.2, rim = 3.0, radius = ${lit(20 / 64)}, quality = high, edges = transparent`,
			normalised(outer.map((a, i) => 4 * a - 3 * (inner[i] ?? 0))),
			BOKEH_LIMITS.rim,
		),
	);
	for (const size of [sized(96, 64), sized(48, 96)]) {
		const kernel = normalised(
			apertureCoverage(
				{ blades: 5, curvature: 0.2, rotation: 0 },
				[8, 22],
				1,
				size,
				centreOf(size),
			),
		);
		fixtures.push(
			bokehPointFixture(
				`bokeh-point-oval-${String(size.width)}x${String(size.height)}`,
				`A point blurred by an oval of 8 by 22 pixels, High, on a ${String(size.width)} by ${String(size.height)} canvas: the aperture's shape, normalised.`,
				size,
				`blade_count = 5, curvature = 0.2, radius = vec2f(${lit(8 / size.height)}, ${lit(22 / size.height)}), quality = high, edges = transparent`,
				kernel,
				BOKEH_LIMITS.oval,
			),
		);
	}
	return fixtures;
}

/** The blur maps and apertures that take a texture, each as a group text value. */
const BOKEH_MODES = {
	uniform: "",
	map: ", amount = blur_map, map = ramp.v, values = data",
	spread: ", amount = blur_map, map = ramp.v, values = data, map_edges = spread",
	depth: ", amount = depth, depth_map = ramp.v, values = data, max_radius = 0.15",
	distance:
		", amount = depth, depth_type = near_is_black, depth_map = ramp.v, values = data, max_radius = 0.15",
	custom: ", aperture = custom, shape = ramp.v",
} as const;

const BOKEH_RAMP = `let ramp = render {
		out v: vec4f = vec4f(vec3f(select(0.2, 0.8, distance(uv(), vec2f(0.5)) < 0.25)), 1.0)
	}`;

function radiusZeroFixtures(): Fixture[] {
	const size = sized(48, 40);
	const random = randomNumbers(11);
	const pixels = Array.from({ length: size.width * size.height }, (): Rgb4 => [
		Math.floor(random() * 256),
		Math.floor(random() * 256),
		Math.floor(random() * 256),
		Math.floor(random() * 256),
	]);
	const image = painted("image", size, (x, y) => pixels[y * size.width + x] ?? [0, 0, 0, 255]);
	const expected = expectedImage(size, (x, y) => {
		const [r = 0, g = 0, b = 0, a = 0] = pixels[y * size.width + x] ?? [];
		return [loaded(r), loaded(g), loaded(b), half(a / 255)];
	});
	return Object.entries(BOKEH_MODES).map(([mode, args]) =>
		ditherFixture(
			`bokeh-radius-0-${mode}`,
			`Random RGBA of 48 by 40 blurred by radius 0 in the ${mode} mode: the input comes back, colour and alpha.`,
			size,
			`${BOKEH_RAMP}
		let blurred = bokeh_blur(image, radius = 0.0, quality = normal${args})
		out result = blurred`,
			{ images: [image], expected: [expected, BOKEH_LIMITS.radiusZero] },
		),
	);
}

type Rgb4 = [number, number, number, number];

function constantFixtures(): Fixture[] {
	const size = sized(64, 48);
	return ["clamp", "repeat", "mirror", "transparent"].flatMap((edges) => {
		const inside = (x: number, y: number) =>
			edges !== "transparent" || (x >= 12 && x < 52 && y >= 12 && y < 36);
		const expected = expectedImage(size, (x, y) =>
			inside(x, y) ? [0.25, 0.5, 0.75, 1] : [NaN, NaN, NaN, NaN],
		);
		// The uniform blur and the sampled gather each read past the edges in their own way.
		const modes = Object.entries(BOKEH_MODES).filter(
			([mode]) => mode === "uniform" || mode === "map" || edges === "clamp",
		);
		return modes.map(([mode, args]) =>
			ditherFixture(
				`bokeh-constant-${edges}-${mode}`,
				`A flat colour blurred in the ${mode} mode with ${edges} edges at Normal: the colour stays, in the canvas or, for transparent edges, the middle.`,
				size,
				`let flat = render {
			out v: vec4f = vec4f(0.25, 0.5, 0.75, 1.0)
		}
		${BOKEH_RAMP}
		let blurred = bokeh_blur(flat.v, radius = 0.15, quality = normal, edges = ${edges}${args})
		out result = blurred`,
				{ expected: [expected, BOKEH_LIMITS.constant] },
			),
		);
	});
}

function alphaFixtures(): Fixture[] {
	const size = sized(64, 48);
	const random = randomNumbers(5);
	const pixels = Array.from({ length: size.width * size.height }, (_, i): Rgb4 => {
		const x = i % size.width;
		const y = Math.floor(i / size.width);
		if ((Math.floor(x / 8) + Math.floor(y / 8)) % 2 === 1) return [255, 0, 0, 0];
		return [0, Math.floor(random() * 256), Math.floor(random() * 256), 255];
	});
	const image = painted("image", size, (x, y) => pixels[y * size.width + x] ?? [0, 0, 0, 0]);
	const redAndMean = (mode: string, args: string, quality: string) =>
		ditherFixture(
			`bokeh-alpha-${mode}`,
			`Transparent red and opaque blocks blurred ${quality === "high" ? "uniformly" : "by a blur map"} at ${quality} quality: no red leaks out of the transparent blocks.`,
			size,
			`${BOKEH_RAMP}
		let blurred = bokeh_blur(image, radius = 0.15, quality = ${quality}${args})
		out result = vec4f(blurred.x * blurred.w, 0.0, 0.0, 1.0)`,
			{
				images: [image],
				expected: [expectedImage(size, () => [0, 0, 0, 1]), BOKEH_LIMITS.alphaRed],
			},
		);
	const alphaMean = ditherFixture(
		"bokeh-alpha-mean",
		"Transparent red and opaque blocks blurred uniformly at High: the mean alpha of the picture is kept.",
		size,
		`let blurred = render {
			@format(rgba32float) out v: vec4f = bokeh_blur(image, radius = 0.15, quality = high)
		}
		repeat ${String(size.height)} as row {
			state total: f32 = 0.0
			repeat ${String(size.width)} as column {
				state sum: f32 = total
				sum += load_texel(blurred.v, vec2i(column, row), 0).w - load_texel(image, vec2i(column, row), 0).w
			}
			total = sum
		}
		out result = vec4f(abs(total) / ${String(size.width * size.height)}.0, 0.0, 0.0, 1.0)`,
		{
			images: [image],
			expected: [expectedImage(size, () => [0, 0, 0, 1]), BOKEH_LIMITS.alphaMean],
		},
	);
	return [
		redAndMean("uniform", "", "high"),
		redAndMean("map", ", amount = blur_map, map = ramp.v, values = data", "normal"),
		alphaMean,
	];
}

/** The brute force gather a Reference blur should match: each pixel averages the pixels within its own radius. */
function bruteMapBlur(
	{ width, height }: Size,
	colour: (x: number, y: number) => number[],
	value: (x: number, y: number) => number,
	radius: number,
	spread: boolean,
): number[][] {
	const ss = 4;
	const offsets = Array.from({ length: ss }, (_, s) => (s + 0.5) / ss - 0.5);
	const covered = (dx: number, dy: number, r: number) => {
		const d = Math.hypot(dx, dy);
		if (d + 0.71 <= r) return 1;
		if (d - 0.71 >= r) return 0;
		let hits = 0;
		for (const a of offsets)
			for (const b of offsets) if ((dx + a) ** 2 + (dy + b) ** 2 <= r * r) hits++;
		return hits / (ss * ss);
	};
	const n = Math.floor(radius) + 1;
	const out: number[][] = [];
	for (let y = 0; y < height; y++) {
		for (let x = 0; x < width; x++) {
			const kp = value(x, y);
			const sum = [0, 0, 0];
			let total = 0;
			for (let dy = -n; dy <= n; dy++) {
				for (let dx = -n; dx <= n; dx++) {
					const qx = Math.min(Math.max(x + dx, 0), width - 1);
					const qy = Math.min(Math.max(y + dy, 0), height - 1);
					const kq = value(x + dx >= 0 && x + dx < width ? x + dx : qx, qy);
					const k = spread ? kq : Math.min(kq, kp);
					const area = Math.PI * (k * radius) ** 2;
					const w =
						area <= 1
							? dx === 0 && dy === 0
								? 1
								: 0
							: covered(dx, dy, k * radius) / area;
					if (!w) continue;
					const c = colour(qx, qy);
					for (let i = 0; i < 3; i++) sum[i] = (sum[i] ?? 0) + w * (c[i] ?? 0);
					total += w;
				}
			}
			out.push(sum.map((v) => v / total));
		}
	}
	return out;
}

function mapStepFixtures(): Fixture[] {
	const size = sized(96, 64);
	const bytes = randomBytes(size, 3);
	const image = byteImage("image", size, bytes);
	const brute = bruteMapBlur(
		size,
		(x, y) => (bytes[y * size.width + x] ?? [0, 0, 0]).map(loaded),
		(x) => ((x + 0.5) / size.width > 0.5 ? 1.0 : 0.2),
		10,
		false,
	);
	const expected = expectedImage(size, (x, y) => {
		const [r = 0, g = 0, b = 0] = brute[y * size.width + x] ?? [];
		return [r, g, b, 1];
	});
	return (["reference", "normal"] as const).map((quality) =>
		ditherFixture(
			`bokeh-map-step-${quality}`,
			`Noise blurred by a blur map that is 0.2 left of the middle and 1 right of it, 10 pixels, disc aperture, ${quality} quality, against each pixel's average over its own radius.`,
			size,
			`let ramp = render {
			out v: vec4f = vec4f(vec3f(select(0.2, 1.0, uv().x > 0.5)), 1.0)
		}
		let blurred = bokeh_blur(image, radius = ${lit(10 / size.height)}, curvature = 1.0, amount = blur_map, map = ramp.v, values = data, quality = ${quality})
		out result = blurred`,
			{ images: [image], expected: [expected, BOKEH_LIMITS.mapStep[quality]] },
		),
	);
}

type SceneOptions = { subject: boolean; near: boolean; pure: boolean };

/**
 * A layered picture of sky, pillars, points, a subject and a near object, each
 * shape a pixel test; `pure` drops every red but the subject's.
 */
function sceneColour({ width: W, height: H }: Size, { subject, near, pure }: SceneOptions) {
	const random = randomNumbers(7);
	const palette: Rgb[] = [
		[255, 244, 200],
		[255, 190, 90],
		[150, 210, 255],
		[255, 255, 255],
	];
	const points = Array.from({ length: 60 }, () => {
		const x = random() * W;
		const y = random() * H * 0.65;
		const colour = palette[Math.floor(random() * palette.length)] ?? [255, 255, 255];
		return {
			x,
			y,
			radius: 0.5 + random() * 0.7,
			colour: pure ? ([0, 255, 255] as Rgb) : colour,
		};
	});
	const cx = W * 0.5;
	const cy = H * 0.55;
	const rad = H * 0.25;
	return (px: number, py: number): Rgb => {
		const t = py / H;
		let c: Rgb = pure ? [0, 30 + 70 * t, 90 - 50 * t] : [10 + 30 * t, 20 + 40 * t, 60 - 20 * t];
		if (py >= H * 0.55) {
			for (let i = 0; i < 14; i++) {
				const x0 = (i * W) / 14;
				if (px >= x0 && px < x0 + W / 40) c = pure ? [0, 140, 90] : [60, 90, 50];
			}
		}
		for (const p of points) {
			if (Math.hypot(px - p.x, py - p.y) <= p.radius) c = p.colour;
		}
		if (subject) {
			if (Math.hypot(px - cx, py - cy) <= rad) c = pure ? [255, 0, 0] : [230, 200, 170];
			if (!pure) {
				const mouthY = cy + 0.42 * rad;
				if (((px - cx) / (0.4 * rad)) ** 2 + ((py - mouthY) / (0.25 * rad)) ** 2 <= 1) {
					c = [200, 30, 40];
				}
			}
		}
		if (near) {
			if (px >= W * 0.12 && px < W * 0.2) c = [200, 140, 30];
			if (((px - W * 0.835) / (W * 0.115)) ** 2 + ((py - H * 0.82) / (H * 0.2)) ** 2 <= 1) {
				c = [40, 160, 170];
			}
		}
		return c;
	};
}

/** Each pixel's colour: the scene sampled 4 by 4 within it, so a point a pixel across comes out dim. */
function scenePixel(size: Size, options: SceneOptions): (x: number, y: number) => Rgb {
	const colour = sceneColour(size, options);
	const offsets = [0.125, 0.375, 0.625, 0.875];
	return (x, y) => {
		const sum: Rgb = [0, 0, 0];
		for (const u of offsets) {
			for (const v of offsets) {
				const c = colour(x + u, y + v);
				for (let i = 0; i < 3; i++) sum[i] = (sum[i] ?? 0) + (c[i] ?? 0) / 16;
			}
		}
		return sum;
	};
}

function sceneImage(id: string, size: Size, options: SceneOptions): Painted {
	const colour = scenePixel(size, options);
	return painted(id, size, (x, y) => {
		const [r, g, b] = colour(x, y);
		return [Math.round(r), Math.round(g), Math.round(b), 255];
	});
}

/** The depth map: 0.2 behind, the subject at 0.5 and the near object at 0.85, as a render. */
function depthMapText({ width: W, height: H }: Size, subject: boolean, near: boolean): string {
	let e = "0.2";
	if (subject) {
		e = `select(${e}, 0.5, length((uv() - vec2f(0.5, 0.45)) * vec2f(${String(W)}.0, ${String(H)}.0)) < ${lit(H * 0.25)})`;
	}
	if (near) {
		e = `select(${e}, 0.85, uv().x >= 0.12 && uv().x < 0.2)`;
		e = `select(${e}, 0.85, length((uv() - vec2f(0.835, 0.18)) / vec2f(0.115, 0.2)) < 1.0)`;
	}
	return `let z = render {
			out v: vec4f = vec4f(vec3f(${e}), 1.0)
		}`;
}

function depthFixtures(): Fixture[] {
	const size = sized(192, 120);
	const depthCall = `amount = depth, depth_map = z.v, values = data, radius = 0.3, max_radius = 0.06`;

	// The subject is in focus, the background behind: the subject's pixels come back as they went in,
	// and no red bleeds out of it.
	const pure = scenePixel(size, { subject: true, near: false, pure: true });
	const pureImage = painted("image", size, (x, y) => {
		const [r, g, b] = pure(x, y);
		return [Math.round(r), Math.round(g), Math.round(b), 255];
	});
	const subjectCentre = [size.width * 0.5, size.height * 0.55];
	const subjectRadius = size.height * 0.25;
	const distance = (x: number, y: number) =>
		Math.hypot(x + 0.5 - (subjectCentre[0] ?? 0), y + 0.5 - (subjectCentre[1] ?? 0)) -
		subjectRadius;
	const inside = expectedImage(size, (x, y) =>
		distance(x, y) < -1.5
			? pure(x, y).map((v, i) => (i < 3 ? loaded(Math.round(v)) : 1))
			: [NaN, NaN, NaN, NaN],
	);
	const outside = expectedImage(size, (x, y) =>
		distance(x, y) > 1.5 ? [0, NaN, NaN, NaN] : [NaN, NaN, NaN, NaN],
	);
	const subject = textFixture(
		"bokeh-depth-subject",
		probeText(
			["image"],
			`${depthMapText(size, true, false)}
		let blurred = bokeh_blur(image, ${depthCall}, quality = high)
		out result = blurred`,
		),
		[pureImage],
		{
			description:
				"A red subject in focus over a background with no red, blurred by depth at High: the subject comes back as it went in, and no red reaches the background.",
			size,
			checks: [],
		},
		[
			[inside, BOKEH_LIMITS.depthSubject],
			[outside, BOKEH_LIMITS.depthOutside],
		],
	);

	// Normal against Reference in one picture: their difference is the error.
	const scene = sceneImage("image", size, { subject: true, near: true, pure: false });
	const sceneFixture = ditherFixture(
		"bokeh-depth-scene",
		"A layered scene blurred by depth, Normal against Reference: their difference is what the gather costs.",
		size,
		`${depthMapText(size, true, true)}
		let normal_blur = bokeh_blur(image, ${depthCall}, quality = normal)
		let reference_blur = bokeh_blur(image, ${depthCall}, quality = reference)
		out result = abs(normal_blur - reference_blur)`,
		{
			images: [scene],
			expected: [expectedImage(size, () => [0, 0, 0, 0]), BOKEH_LIMITS.depthScene],
		},
	);
	return [subject, sceneFixture];
}

/** An F of white on black, 96 pixels, upright, with its strokes inclusive as PIL draws them. */
function fInside(x: number, y: number): boolean {
	return (
		(x >= 16 && x <= 36 && y >= 8 && y <= 88) ||
		(x >= 36 && x <= 84 && y >= 8 && y <= 28) ||
		(x >= 36 && x <= 68 && y >= 40 && y <= 58)
	);
}

/** The F box-resampled to 64 pixels square, each pixel the area-weighted mean of the F's. */
function fResampled(): number[] {
	const scale = 96 / 64;
	const out: number[] = [];
	for (let j = 0; j < 64; j++) {
		for (let i = 0; i < 64; i++) {
			let sum = 0;
			let weight = 0;
			for (let sy = Math.floor(j * scale); sy < Math.ceil((j + 1) * scale); sy++) {
				for (let sx = Math.floor(i * scale); sx < Math.ceil((i + 1) * scale); sx++) {
					const w =
						(Math.min((j + 1) * scale, sy + 1) - Math.max(j * scale, sy)) *
						(Math.min((i + 1) * scale, sx + 1) - Math.max(i * scale, sx));
					if (w <= 0) continue;
					sum += w * (fInside(sx, sy) ? 1 : 0);
					weight += w;
				}
			}
			out.push(sum / weight);
		}
	}
	return out;
}

function customFixtures(): Fixture[] {
	const size = sized(96, 96);
	const dot = painted("image", size, (x, y) =>
		x === 47 && y === 47 ? [255, 255, 255, 255] : [0, 0, 0, 255],
	);
	const shape = painted("shape", size, (x, y) =>
		fInside(x, y) ? [255, 255, 255, 255] : [0, 0, 0, 255],
	);
	const resampled = fResampled();
	const raw = Array.from({ length: 96 * 96 }, (_, i) => {
		const x = i % 96;
		const y = Math.floor(i / 96);
		return x >= 16 && x < 80 && y >= 16 && y < 80
			? (resampled[(y - 16) * 64 + (x - 16)] ?? 0)
			: 0;
	});
	const upright = normalised(raw);
	// Anticlockwise, in the y-up frame the aperture is drawn in: the pixel at (x, y) takes the source's (95 - y, x).
	const turned = Array.from({ length: 96 * 96 }, (_, i) => {
		const x = i % 96;
		const y = Math.floor(i / 96);
		return raw[x * 96 + (95 - y)] ?? 0;
	});
	const turnedNormal = normalised(turned);
	const make = (
		name: string,
		description: string,
		quality: string,
		rotation: number,
		kernel: number[],
		limits: ImageLimits,
	) =>
		ditherFixture(
			name,
			description,
			size,
			`let blurred = bokeh_blur(image, radius = ${lit(32 / 96)}, aperture = custom, shape = shape, rotation = ${lit(rotation)}, quality = ${quality})
		out result = vec4f(blurred.x * blurred.w, 0.0, 0.0, 1.0)`,
			{
				images: [dot, shape],
				expected: [
					expectedImage(size, (x, y) => [kernel[y * 96 + x] ?? 0, 0, 0, 1]),
					limits,
				],
			},
		);
	return [
		make(
			"bokeh-custom-f",
			"A point blurred by an F as aperture, drawn upright 64 pixels square, Reference: the F's shape, normalised.",
			"reference",
			0,
			upright,
			BOKEH_LIMITS.custom,
		),
		make(
			"bokeh-custom-f-turned",
			"A point blurred by an F as aperture turned 90 degrees anticlockwise, Normal: the F's shape turned, normalised.",
			"normal",
			90,
			turnedNormal,
			BOKEH_LIMITS.customTurned,
		),
	];
}

/** A source of another size than the canvas: radius 0 samples it at the canvas' pixels. */
function sourceSizeFixture(): Fixture {
	const source = sized(96, 64);
	const canvas = sized(64, 40);
	const byte = (i: number) => Math.round((255 * Math.min(Math.max(i, 0), 95)) / 95);
	const image = painted("image", source, (x) => [byte(x), byte(x), byte(x), 255]);
	const expected = expectedImage(canvas, (x) => {
		const u = ((x + 0.5) / canvas.width) * source.width - 0.5;
		const left = Math.floor(u);
		const f = u - left;
		const v = loaded(byte(left)) * (1 - f) + loaded(byte(left + 1)) * f;
		return [v, v, v, 1];
	});
	return ditherFixture(
		"bokeh-source-size",
		"A 96 by 64 gradient blurred by radius 0 on a 64 by 40 canvas: the gradient is sampled at the canvas' pixels.",
		canvas,
		`let blurred = bokeh_blur(image, radius = 0.0, quality = normal)
		out result = blurred`,
		{ images: [image], expected: [expected, BOKEH_LIMITS.sourceSize] },
	);
}

/** A step blur map given as an image, against the same map as data: the image's sRGB reads as its light. */
function mapImageFixture(): Fixture {
	const size = sized(96, 64);
	const map = painted("mapimage", size, (x) => (x < 48 ? [0, 0, 0, 255] : [128, 128, 128, 255]));
	const image = pointImage("image", size);
	const light = 128 / 255;
	return ditherFixture(
		"bokeh-map-image",
		"A point blurred by a blur map given as an image, 0 and 128 in sRGB, against the same values as data: an Image map reads the sRGB value, so they match.",
		size,
		`let from_image = bokeh_blur(image, radius = ${lit(10 / size.height)}, curvature = 1.0, amount = blur_map, map = mapimage, quality = normal)
		let ramp = render {
			out v: vec4f = vec4f(vec3f(select(0.0, ${String(light)}, uv().x > 0.5)), 1.0)
		}
		let from_data = bokeh_blur(image, radius = ${lit(10 / size.height)}, curvature = 1.0, amount = blur_map, map = ramp.v, values = data, quality = normal)
		out result = abs(from_image - from_data)`,
		{
			images: [image, map],
			expected: [expectedImage(size, () => [0, 0, 0, 0]), BOKEH_LIMITS.mapImage],
		},
	);
}

/** About twice the error measured on WebGPU, but for the depth scene, whose lone bright points speckle. */
const BOKEH_LIMITS = {
	point: { maxMean: 1e-5, maxError: 1e-3 },
	rim: { maxMean: 1e-5, maxError: 1e-3 },
	oval: { maxMean: 5e-6, maxError: 5e-4 },
	// The random pixels read the image through the GPU's own sRGB decode, good to about 0.5% of a value.
	radiusZero: { maxError: 0.005 },
	constant: { maxError: 1e-3 },
	alphaRed: { maxError: 0 },
	alphaMean: { maxError: 5e-4 },
	mapStep: {
		reference: { maxMean: 1.5e-3, maxError: 8e-3 },
		normal: { maxMean: 0.04, maxError: 0.25 },
	},
	depthSubject: { maxError: 1e-3 },
	depthOutside: { maxError: 0.012 },
	depthScene: { maxMean: 0.0065, maxError: 0.12 },
	lonePoints: {
		map: { maxMean: 6e-5, maxError: 1e-3 },
		custom: { maxMean: 2e-5, maxError: 4e-4 },
		depth: { maxMean: 1e-4, maxError: 0.1 },
		dense: { maxMean: 0.01, maxError: 0.12 },
	},
	custom: { maxMean: 2e-5, maxError: 1e-3 },
	customTurned: { maxMean: 2e-4, maxError: 1.5e-3 },
	sourceSize: { maxError: 0.002 },
	// A half-float step of an alpha near 1, which drivers round to either side.
	mapImage: { maxError: 5e-4 },
} satisfies Record<string, ImageLimits | Record<string, ImageLimits>>;

function bokehFixtures(): Fixture[] {
	return [
		...pointFixtures(),
		...radiusZeroFixtures(),
		...constantFixtures(),
		...alphaFixtures(),
		...mapStepFixtures(),
		...depthFixtures(),
		...customFixtures(),
		sourceSizeFixture(),
		mapImageFixture(),
		...lonePointFixtures(),
		...bokehTimingFixtures(),
	];
}

/** Group text for an image of `ground` with a lone point of each `[x, y, [r, g, b]]` pixel, `size` big. */
function pointsPicture(
	size: Size,
	ground: number,
	points: [number, number, [number, number, number]][],
): string {
	const at = (x: number, y: number) =>
		`floor(uv().x * ${String(size.width)}) == ${String(x)} && floor((1 - uv().y) * ${String(size.height)}) == ${String(y)}`;
	const lit = points
		.map(
			([x, y, [r, g, b]]) =>
				`select(vec3f(0.0), vec3f(${String(r)}, ${String(g)}, ${String(b)}), ${at(x, y)})`,
		)
		.join(" + ");
	return `  let image = render {
    @format(rgba16float) out color: vec4f = vec4f(${lit} + ${String(ground)}, 1)
  }`;
}

/** Group text for an image of `ground` with a lone point of 2 on a lattice 5 pixels apart, and two of 8 by the edges. */
function latticePicture(size: Size, ground: number): string {
	return `  let column = i32(floor(uv().x * ${String(size.width)}))
  let row = i32(floor((1 - uv().y) * ${String(size.height)}))
  let on_lattice = column >= 20 && column < 130 && column % 5 == 0 && row >= 20 && row < 90 && row % 5 == 0
  let by_edge = row == 60 && (column == 3 || column == ${String(size.width - 4)})
  let light = select(select(0.0, 8.0, by_edge), 2.0, on_lattice)
  let image = render {
    @format(rgba16float) out color: vec4f = vec4f(vec3f(light + ${String(ground)}), 1)
  }`;
}

/**
 * Lone bright points blurred at Normal, against Reference: their difference is what the gather
 * costs, which the points drawn as the aperture's shape keep small.
 */
function lonePointFixtures(): Fixture[] {
	const size = { width: 192, height: 120 };
	const few: [number, number, [number, number, number]][] = [
		[40, 40, [1, 1, 1]],
		[100, 30, [5, 5, 5]],
		[150, 80, [20, 8, 2]],
		[60, 95, [1, 0.1, 0.1]],
		[130, 45, [2, 2, 0.5]],
	];
	const ramp = `  let ramp = render {
    @format(rgba16float) out v: vec4f = vec4f(vec3f(0.5 + 0.5 * uv().x), 1)
  }`;
	const aperture = `  let aperture_image = render @size(px(32, 32)) {
    @format(rgba16float) out v: vec4f = vec4f(vec3f(select(0.0, 1.0, length(uv() - 0.5) < 0.45 && abs(uv().x - 0.5) < 0.3)), 1)
  }`;
	const fixture = (
		name: string,
		description: string,
		picture: string,
		args: string,
		limits: ImageLimits,
	) =>
		textFixture(
			name,
			`group probe {
${picture}
${ramp}
${aperture}
  let normal_blur = bokeh_blur(image.color, radius = 0.1, quality = normal, ${args})
  let reference_blur = bokeh_blur(image.color, radius = 0.1, quality = reference, ${args})
  out result: vec4f = vec4f(abs(normal_blur.xyz * normal_blur.w - reference_blur.xyz * reference_blur.w), 1)
}`,
			[],
			{ description, size, format: FORMAT, checks: [] },
			[[expectedImage(size, () => [0, 0, 0, 1]), limits]],
		);
	return [
		fixture(
			"bokeh-lone-points-map",
			"Five lone points of 1 to 20 blurred by a blur map that grows left to right, Normal against Reference.",
			pointsPicture(size, 0.05, few),
			"amount = blur_map, map = ramp.v, values = data",
			BOKEH_LIMITS.lonePoints.map,
		),
		fixture(
			"bokeh-lone-points-spread",
			"Five lone points of 1 to 20 blurred by a blur map that grows left to right and spreads past sharper areas, Normal against Reference.",
			pointsPicture(size, 0.05, few),
			"amount = blur_map, map = ramp.v, values = data, map_edges = spread",
			BOKEH_LIMITS.lonePoints.map,
		),
		fixture(
			"bokeh-lone-points-custom",
			"Five lone points of 1 to 20 blurred by an aperture image, Normal against Reference.",
			pointsPicture(size, 0.05, few),
			"aperture = custom, shape = aperture_image.v",
			BOKEH_LIMITS.lonePoints.custom,
		),
		fixture(
			"bokeh-lone-points-depth",
			"Five lone points of 1 to 20 blurred by depth, Normal against Reference.",
			pointsPicture(size, 0.05, few),
			"amount = depth, depth_map = ramp.v, depth_type = near_is_black, values = data, focus = 0.5, focus_range = 0.02, far_blur = 0.5, max_radius = 0.1",
			BOKEH_LIMITS.lonePoints.depth,
		),
		fixture(
			"bokeh-lone-points-dense",
			"A lattice of 308 points 5 pixels apart, with two by the picture's edges, blurred by a blur map: more points to a square and to a pixel than the sprites take, Normal against Reference.",
			latticePicture(size, 0.05),
			"amount = blur_map, map = ramp.v, values = data",
			BOKEH_LIMITS.lonePoints.dense,
		),
	];
}

/** A blur map blur at Normal at 1080p, timed: a smooth picture, and with 250 lone points in it. */
function bokehTimingFixtures(): Fixture[] {
	const size = { width: 1920, height: 1080 };
	return [false, true].map((points) =>
		textFixture(
			`bokeh-time-1080p-map${points ? "-points" : ""}`,
			`group probe {
  let image = render {
    @format(rgba16float) out color: vec4f = vec4f(vec3f(0.3 + 0.25 * sin(uv().x * 9 + uv().y * 4) * cos(uv().y * 7) + 0.1 * smoothstep(0.7, 0.8, sin(uv().x * 31) * sin(uv().y * 23)))${points ? " + select(vec3f(0.0), vec3f(8.0, 6.0, 3.0), fract(floor(uv().x * 1920) * 0.0123 + floor((1 - uv().y) * 1080) * 0.4567) < 0.00012)" : ""}, 1)
  }
  let ramp = render {
    @format(rgba16float) out v: vec4f = vec4f(vec3f(0.5 + 0.5 * uv().x), 1)
  }
  out result: vec4f = bokeh_blur(image.color, radius = 0.05, quality = normal, amount = blur_map, map = ramp.v, values = data)
}`,
			[],
			{
				description: `A 1920 by 1080 picture${points ? " with about 250 lone bright points in it" : ""} blurred at Normal by a blur map, measured and not checked.`,
				size,
				format: FORMAT,
				checks: [],
				timed: true,
			},
		),
	);
}

/** How many times a noise fixture draws its pass in a frame: one pass is below what a frame's timing resolves. */
const NOISE_PASSES = 4;

/**
 * A noise or Voronoi group drawn at 1080p and timed: `body` is group text that reads the
 * coordinates `p2` and `p3` (about 20 cells to the canvas height; `time()` is the third axis)
 * and sets `value`. The noise stays per pixel in the shader because the coordinates come from
 * the uv. A frame draws the pass `NOISE_PASSES` times, each reading the one before, so that
 * none is left out and the whole is long enough to time.
 */
function noiseTimingFixture(name: string, body: string, description: string): Fixture {
	const size = { width: 1920, height: 1080 };
	const source = `group test-noise {\n  in image: texture\n  let uv_scaled = uv() * vec2f(35.5556, 20.0)\n  let p2 = uv_scaled\n  let p3 = vec3f(uv_scaled.x, uv_scaled.y, time().seconds)\n  let p4 = vec4f(uv_scaled.x, uv_scaled.y, time().seconds, time().seconds * 0.5)\n  let before = sample_texture(image, uv()).color.x\n${body}\n  let mixed = value + before * 0.5\n  out result: vec4f = vec4f(mixed, mixed, mixed, 1.0)\n}`;
	const built = buildGroupText(source, []);
	if (!built.ok) {
		throw new Error(`${name}: ${built.errors.map((e) => JSON.stringify(e)).join("\n")}`);
	}
	const test = built.entries.at(-1);
	if (!test) throw new Error(`${name} has no group`);
	const handle = (side: "inputs" | "outputs", key: string) => {
		const found = test.definition[side].find((h) => h.key === key);
		if (!found) throw new Error(`${name}: the group has no ${key}`);
		return found.id;
	};
	const passes = Array.from({ length: NOISE_PASSES }, (_, i) => i + 1);
	const render = { type: "render-texture" as const, data: renderItem("rgba8unorm") };
	return {
		name: `noise-time-1080p-${name}`,
		model: graph(
			[
				{
					id: "content",
					type: "custom-wgsl",
					data: {
						code: "color = vec4f(uv.x, uv.y, 0.0, 1.0);",
						sockets: {
							inputs: [{ id: "uv", label: "uv", type: "vec2f" as const }],
							outputs: [{ id: "color", label: "color", type: "vec4f" as const }],
						},
					},
				},
				{ id: "uv", type: "uv" },
				{ id: "drawn0", ...render },
				...passes.flatMap((k) => [
					{ id: `test${String(k)}`, type: "node-group" as const, group: test.id },
					{ id: `drawn${String(k)}`, ...render },
				]),
			],
			[
				["uv", "uv", "content", "uv"],
				["content", "color", "drawn0", "item"],
				...passes.flatMap((k): TestLink[] => [
					[
						`drawn${String(k - 1)}`,
						"item",
						`test${String(k)}`,
						handle("inputs", "image"),
					],
					[`test${String(k)}`, handle("outputs", "result"), `drawn${String(k)}`, "item"],
				]),
				[`drawn${String(NOISE_PASSES)}`, "item", "out", "color"],
			],
			[],
			JSON.parse(
				JSON.stringify(
					Object.fromEntries(built.entries.map((entry) => [entry.id, entry.definition])),
				),
			) as GraphProject["definitions"],
		),
		expect: {
			description: `${description}, drawn ${String(NOISE_PASSES)} times a frame at 1920 by 1080, measured and not checked.`,
			size,
			format: FORMAT,
			checks: [],
			timed: true,
		},
	};
}

/** Voronoi's lattice for `p`, the group text the Voronoi Texture group starts with. */
const VORONOI_LATTICE = (p: string) =>
	`  let corner = floor(${p})\n  let local_position = ${p} - corner\n`;

function noiseTimingFixtures(): Fixture[] {
	const voronoi = (dims: "2" | "3" | "4", reads: string) =>
		`  let v = voronoi_texture(p${dims})\n  let value = ${reads}\n`;
	const allOutputs = "v.distance + v.color.x + v.smooth_distance + v.edge";
	const fixtures: Fixture[] = [];
	for (const dims of ["2", "3"] as const) {
		const d = `${dims}D`;
		const lower = d.toLowerCase();
		fixtures.push(
			noiseTimingFixture(
				`noise-${lower}`,
				`  let n = fractal_noise(p${dims})\n  let value = n.fac\n`,
				`Noise Texture in ${d}`,
			),
			noiseTimingFixture(
				`simplex-${lower}`,
				`  let value = opensimplex_noise(p${dims})\n`,
				`OpenSimplex Noise in ${d}`,
			),
			noiseTimingFixture(
				`fractal-voronoi-${lower}`,
				`  let v = fractal_voronoi(p${dims})\n  let value = v.distance + v.color.x\n`,
				`Fractal Voronoi in ${d}`,
			),
			noiseTimingFixture(
				`voronoi-${lower}`,
				voronoi(dims, allOutputs),
				`Voronoi Texture in ${d}, reading its distance, color, smooth distance and edge`,
			),
			noiseTimingFixture(
				`voronoi-nearest-${lower}`,
				voronoi(dims, "v.distance + v.color.x"),
				`Voronoi Texture's nearest distance and color in ${d}`,
			),
			noiseTimingFixture(
				`voronoi-smooth-${lower}`,
				voronoi(dims, "v.smooth_distance"),
				`Voronoi Texture's smooth distance in ${d}`,
			),
			noiseTimingFixture(
				`voronoi-edge-${lower}`,
				voronoi(dims, "v.edge"),
				`Voronoi Texture's distance to the edge in ${d}`,
			),
			noiseTimingFixture(
				`voronoi-bisector-${lower}`,
				`${VORONOI_LATTICE(`p${dims}`)}  let nearest = voronoi_nearest(corner, local_position, 1.0, 0, euclidean, 0.5)\n  let value = voronoi_bisector(nearest.f1_point - local_position, nearest.f2_point - local_position, euclidean, 0.5)\n`,
				`The bisector distance between Voronoi's two nearest points in ${d}`,
			),
		);
	}
	for (const [name, reads, what] of [
		["voronoi", allOutputs, "reading its distance, color, smooth distance and edge"],
		["voronoi-smooth", "v.smooth_distance", "smooth distance"],
		["voronoi-edge", "v.edge", "distance to the edge"],
	] as const) {
		fixtures.push(
			noiseTimingFixture(
				`${name}-4d`,
				voronoi("4", reads),
				`Voronoi Texture's ${what} in 4D`,
			),
		);
	}
	fixtures.push(
		// What the passes cost without noise: one texture read and write each.
		noiseTimingFixture("control", "  let value = fract(p2.x)\n", "A pass of no noise"),
		noiseTimingFixture(
			"noise-2d-detail-4",
			`  let n = fractal_noise(p2, detail = 4.0)\n  let value = n.fac\n`,
			"Noise Texture in 2D at Detail 4",
		),
	);
	return fixtures;
}

const fixtures: Fixture[] = [
	...loopFixtures(),
	...mipFixtures(),
	formatFixture("rgba16float"),
	formatFixture("rgba8unorm"),
	formatFixture("rgba32float"),
	sizeFixture(),
	groupLoopFixture(),
	await videoFixture(),
	await computeVideoInvertFixture(),
	...SCENES.map((scene) => flowFixture(scene, { width: 960, height: 540 }, false)),
	flowFixture(TIMING_SCENE, { width: 1920, height: 1080 }, true),
	...BLOCK_SCENES.map(blockFixture),
	blockTimingFixture(8),
	blockTimingFixture(16),
	// Noise of one size alone, which a block of a single row can't be matched by.
	blockSizeFixture(192, 132, 16, { texture: (x, y) => moshValue(x, y) }),
	// A block of the coarse search is four times as large, and one holding content that entered
	// the picture can be wrong.
	blockSizeFixture(192, 132, 8, { margin: 36 }),
	blockSizeFixture(203, 133, 16),
	blockSizeFixture(323, 187, 8),
	blockSizeFixture(131, 99, 32),
	...quadtreeFixtures(),
	...blendFixtures(),
	...computeFixtures(),
	...bufferFixtures(),
	...scatterFixtures(),
	...computeGroupFixtures(),
	...pixelSortFixtures(),
	customWgslTextureFixture(),
	customComputeInvertFixture(),
	customComputeAverageFixture(),
	customComputeHistogramFixture(),
	customComputePackFixture(),
	customComputeZoneBufferFixture(),
	...motionBlurFixtures(),
	...globalMotionFixtures(),
	...stabilizeFixtures(),
	...interpolateFixtures(),
	...datamoshFixtures(),
	...motionTimingFixtures(),
	...blurFixtures(),
	...noiseTimingFixtures(),
	...componentsFixtures(),
	...patternFixtures(),
	...blockFixtures(),
	...resampledFixtures(),
	...paletteFixtures(),
	...ditherTimingFixtures(),
	...diffusionFixtures(),
	...bokehFixtures(),
];

const prefixes = process.argv.slice(2);
const chosen = fixtures.filter(
	({ name }) => prefixes.length === 0 || prefixes.some((prefix) => name.startsWith(prefix)),
);
for (const fixture of chosen) await write(fixture);
// A run of some fixtures leaves the pictures of the others alone.
if (prefixes.length === 0) removeUnusedPictures();
console.log(`wrote ${String(chosen.length)} fixtures to ${FIXTURES}`);
