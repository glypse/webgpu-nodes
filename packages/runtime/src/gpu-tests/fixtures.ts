import {
	analyseAudio,
	type BlockTrack,
	type ColorSpace,
	freeFrameProgram,
	GraphModel,
	type GraphProject,
	newAudioSet,
	type ShaderOptions,
} from "$core";
import {
	type Check,
	exactNumber,
	type FixtureFrame,
	type GpuFixture,
	GpuFixtureSchema,
	type Motion,
	type Tolerance,
} from "$core/testing";
import { type CompiledPlan, type Size, TRACKING_STRIDE, trackingSets } from "$player";

import { decodeClip } from "../audio-decode";
import { blockSourceOf } from "../audio-source";
import { cpuReference } from "./cpu-reference";
import { type Pixels, type TestGpu } from "./harness";
import type { PassCheck } from "./passes";

/** The sets of a fixture's `tracking`, by the key group text and live names give them. */
const TRACKING_KEYS = {
	body: "body",
	lefthand: "leftHand",
	righthand: "rightHand",
	face: "face",
	expression: "expression",
} as const;

export type GpuFixtureFiles = {
	project: GraphProject;
	expect: GpuFixture;
	/**
	 * By the `file` each asset names, relative to the fixture's folder; an image check's picture by
	 * its `hash`, the key of `fixtures/assets/pictures`.
	 */
	files: ReadonlyMap<string, Blob>;
};

/** `fixtures/gpu/<name>/expect.json`, checked against `GpuFixtureSchema`; rejects with what's wrong. */
export async function parseGpuFixture(json: unknown): Promise<GpuFixture> {
	const result = await GpuFixtureSchema["~standard"].validate(json);
	if (result.issues) throw new Error(result.issues.map((issue) => issue.message).join("; "));
	return result.value;
}

type CheckOf<K extends Check["kind"]> = Extract<Check, { kind: K }>;

/**
 * What a fixture's checks measured: `maxError` over its pixel and CPU checks, 0 with none.
 * `key` is the pass's key when a pass check was given and the fixture may be stored (not racing).
 */
export type GpuFixtureResult =
	| { reused: true; key: string }
	| { reused: false; summary: string; maxError: number; key?: string };

type CheckResult = { summary: string; error?: number };

/**
 * Draws the fixture's frames in order with one compiled plan and one
 * simulation state, then runs its checks. Throws on the first failing check.
 */
export async function measureGpuFixture(
	gpu: TestGpu,
	fixture: GpuFixtureFiles,
	mode?: CodegenMode,
	pass?: PassCheck,
): Promise<GpuFixtureResult> {
	const { project, expect, files } = fixture;
	const frameCount = expect.frames.length;
	for (const check of expect.checks) {
		if (check.frame !== undefined && check.frame >= frameCount) {
			throw new Error(`a check reads frame ${String(check.frame)} of ${String(frameCount)}`);
		}
	}
	const assets = project.assets ?? [];
	const hasCpuCheck = expect.checks.some((check) => check.kind === "cpu");
	if (hasCpuCheck && assets.length > 0) {
		throw new Error("cpu checks can't read image assets yet");
	}

	for (const asset of assets) {
		const file = files.get(asset.file);
		if (!file) throw new Error(`fixture has no file "${asset.file}" for asset "${asset.id}"`);
		if (asset.kind !== "audio") gpu.addFile(asset.id, file);
	}

	// The picture every camera of the project shows.
	if (expect.camera !== undefined) {
		const asset = assets.find((a) => a.id === expect.camera);
		const file = asset && files.get(asset.file);
		if (!file) throw new Error(`fixture has no asset "${expect.camera}" for its camera`);
		await gpu.setCameraPicture(file);
	}

	const track = await analysedAudio(project, files);
	const model = new GraphModel(project);
	const { plan, text } = model.renderPlanText({
		...gpu.shader,
		...codegenOptions(model, mode),
	});
	// Many models in one page can exhaust WebAssembly memory before the garbage collector frees them.
	model.dispose();
	// Racing fixtures are never reused or stored: two draws of a frame needn't agree.
	let key: string | undefined;
	if (pass && !expect.racing) {
		const decided = await pass(text);
		if (decided.known) {
			freeFrameProgram(plan.frame);
			plan.player.free();
			return { reused: true, key: decided.key };
		}
		key = decided.key;
	}
	const compiled = await gpu.compile(plan, expect.format);
	if (track) compiled.setBlockSource(blockSourceOf(track));
	const state = gpu.simulation(compiled);
	// The same frames with nothing left out, which must give the same pixels.
	const full = gpu.simulation(compiled);
	full.setDrawAll(true);
	full.setAlias(false);
	const index = (check: Check) => check.frame ?? frameCount - 1;
	const read = new Set(expect.checks.map(index));
	const drawn = new Map<number, Pixels>();
	const results: CheckResult[] = [];
	let timing = "";
	try {
		for (const [i, frame] of expect.frames.entries()) {
			const draw = (of: CompiledPlan) => {
				of.setLiveSource((name) => frame.live?.[name]);
				for (const set of frame.tracking ?? []) {
					const stride = set.set === "expression" ? 1 : TRACKING_STRIDE;
					const values = new Float32Array(set.points.length * stride);
					for (const [at, point] of set.points.entries())
						values.set(point.slice(0, stride), at * stride);
					of.setTracking(
						set.tracker,
						set.person,
						trackingSets[TRACKING_KEYS[set.set]],
						values,
					);
				}
				return gpu.drawCompiled(compiled, expect.size, frame, {
					colorSpace: expect.colorSpace,
					state: of,
				});
			};
			const pixels = await draw(state);
			const whole = await draw(full);
			// A frame drawn again is where the most is left out.
			const repeated = await draw(state);
			const wholeRepeated = await draw(full);
			if (!expect.racing) {
				checkSame(pixels, whole, `frame ${String(i)}`);
				checkSame(repeated, wholeRepeated, `frame ${String(i)} again`);
			}
			if (read.has(i)) drawn.set(i, pixels);
		}
		for (const check of expect.checks) {
			const i = index(check);
			const pixels = drawn.get(i);
			if (!pixels) throw new Error(`frame ${String(i)} was not kept`);
			const frame = expect.frames[i];
			if (!frame) throw new Error(`frame ${String(i)} is missing`);
			switch (check.kind) {
				case "pixels":
					results.push(checkPixels(check, pixels));
					break;
				case "cpu":
					results.push(
						await checkCpu(
							project,
							check,
							expect.size,
							expect.colorSpace,
							frame,
							pixels,
						),
					);
					break;
				case "flow":
					results.push(checkFlow(check, pixels, expect.size));
					break;
				case "image": {
					const file = files.get(check.hash);
					if (!file) throw new Error(`fixture has no picture "${check.hash}"`);
					const data = new Float32Array(await file.arrayBuffer());
					results.push(checkImage(check, data, pixels, expect.size));
					break;
				}
				case "zero": {
					const region = check.region ?? { x: 0, y: 0, ...expect.size };
					const zeros = new Float32Array(region.width * region.height * 4);
					results.push(checkImage(check, zeros, pixels, expect.size));
					break;
				}
			}
		}
		if (expect.timed) {
			const { frame, encoding, gpu: onGpu } = await gpu.frameTime(plan, expect.size);
			timing = `, ${shown(frame)} ms a frame, ${shown(encoding)} ms encoding${onGpu === undefined ? "" : `, ${shown(onGpu)} ms on the GPU`}`;
		}
	} finally {
		if (expect.camera !== undefined) await gpu.setCameraPicture(undefined);
		compiled.destroy();
		state.destroy();
		full.destroy();
		freeFrameProgram(plan.frame);
		track?.free();
	}
	const count = expect.checks.length;
	const errors = results.flatMap(({ error }) => (error === undefined ? [] : [error]));
	const summaries = results.map(({ summary }) => summary).join(", ");
	return {
		reused: false,
		summary: `${String(count)} check${count === 1 ? "" : "s"}: ${summaries}${timing}`,
		maxError: Math.max(0, ...errors),
		key,
	};
}

/** Throws unless the two draws of a frame, with passes left out and not, agree bit for bit. */
function checkSame(skipping: Pixels, full: Pixels, frame: string) {
	const a = new Uint32Array(skipping.data.buffer, skipping.data.byteOffset, skipping.data.length);
	const b = new Uint32Array(full.data.buffer, full.data.byteOffset, full.data.length);
	const at = a.findIndex((value, i) => value !== b[i]);
	if (at >= 0 || a.length !== b.length) {
		throw new Error(`${frame} differs when passes are left out, first at value ${String(at)}`);
	}
}

/** The block analysis of a project's audio files, or nothing when it has none. */
async function analysedAudio(
	project: GraphProject,
	files: ReadonlyMap<string, Blob>,
): Promise<BlockTrack | undefined> {
	const audio = (project.assets ?? []).filter((asset) => asset.kind === "audio");
	if (audio.length === 0) return undefined;
	const clips = newAudioSet();
	try {
		for (const asset of audio) {
			const file = files.get(asset.file);
			if (!file)
				throw new Error(`fixture has no file "${asset.file}" for asset "${asset.id}"`);
			const clip = await decodeClip(new Uint8Array(await file.arrayBuffer()));
			try {
				clips.add(asset.id, clip);
			} finally {
				clip.free();
			}
		}
		return analyseAudio(JSON.stringify(project), clips);
	} finally {
		clips.free();
	}
}

/**
 * How a shader is generated. `uniforms` reads the editable scopes' unlinked
 * inputs from uniforms, as the editor's preview does. `literals` writes them as
 * literals with nothing folded; `folded` folds literal-only nodes and computes
 * every node in the shader rather than in the frame program.
 */
export type CodegenMode = "uniforms" | "literals" | "folded";

function codegenOptions(model: GraphModel, mode: CodegenMode | undefined): ShaderOptions {
	switch (mode) {
		case undefined:
			return {};
		case "uniforms":
			return { uniformScopes: model.editableScopes() };
		case "literals":
			return { noFolding: true };
		case "folded":
			return { noHoisting: true };
	}
}

/** `measureGpuFixture` for a fixture's own row. */
export function runGpuFixture(
	gpu: TestGpu,
	fixture: GpuFixtureFiles,
	pass?: PassCheck,
): Promise<GpuFixtureResult> {
	return measureGpuFixture(gpu, fixture, undefined, pass);
}

/** Compares the GPU's `actual` with the expected value, as `format.ts` defines an off value. */
function compare(
	actual: number,
	expected: number,
	tolerance: Tolerance,
): { error: number; off: boolean } {
	if (Number.isNaN(expected)) {
		return Number.isNaN(actual) ? { error: 0, off: false } : { error: Infinity, off: true };
	}
	if (Number.isNaN(actual)) return { error: Infinity, off: true };
	// A negative zero is a behaviour of its own: it's pinned, so +0 is off.
	if (Object.is(expected, -0)) return { error: 0, off: !Object.is(actual, -0) };
	if (actual === expected) return { error: 0, off: false };
	if (!Number.isFinite(actual) || !Number.isFinite(expected)) {
		return { error: Infinity, off: true };
	}
	const diff = Math.abs(actual - expected);
	return {
		error: diff,
		off: diff > tolerance.abs && diff > tolerance.rel * Math.abs(expected),
	};
}

function component(rgba: ArrayLike<number>, channel: number): number {
	return rgba[channel] ?? NaN;
}

function shown(x: number): string {
	return x === 0 ? "0" : x.toPrecision(2);
}

function checkPixels(check: CheckOf<"pixels">, pixels: Pixels): CheckResult {
	const misses: string[] = [];
	let worst = 0;
	for (const pixel of check.pixels) {
		const got = pixels.at(pixel.x, pixel.y);
		for (const channel of [0, 1, 2, 3] as const) {
			const want = pixel.rgba[channel];
			if (want === null) continue;
			const expected = exactNumber(want);
			const { error, off } = compare(component(got, channel), expected, check.tolerance);
			worst = Math.max(worst, error);
			if (off) {
				misses.push(
					`(${String(pixel.x)}, ${String(pixel.y)}) ${"rgba"[channel] ?? ""}: ${String(got[channel])}, expected ${String(expected)}`,
				);
			}
		}
	}
	if (misses.length > 0) {
		throw new Error(`pixels: ${String(misses.length)} off, ${misses.slice(0, 5).join("; ")}`);
	}
	return { summary: `pixels max error ${shown(worst)}`, error: worst };
}

/**
 * The colour the canvas shows for a value the output node takes: vec4f as it
 * is, vec3f opaque, and narrower values widened to vec3f first (a scalar
 * splatted, a vec2 zero-filled), as the codegen converts them.
 */
async function checkCpu(
	project: GraphProject,
	check: CheckOf<"cpu">,
	size: Size,
	colorSpace: ColorSpace,
	frame: FixtureFrame,
	pixels: Pixels,
): Promise<CheckResult> {
	const { width, height } = size;
	const region = check.region ?? { x: 0, y: 0, width, height };
	const channels = check.channels ?? [0, 1, 2, 3];
	const steps = (from: number, length: number) =>
		Array.from({ length: Math.ceil(length / check.stride) }, (_, i) => from + i * check.stride);
	const xs = steps(region.x, region.width);
	const ys = steps(region.y, region.height);
	const reference = await cpuReference({
		project,
		size,
		colorSpace,
		frame,
		pixels: ys.flatMap((y) => xs.map((x) => [x, y] as const)),
	});
	let worst = 0;
	let compared = 0;
	let off = 0;
	const misses: string[] = [];
	let at = 0;
	for (const y of ys) {
		for (const x of xs) {
			const expected = reference.subarray(at, at + 4);
			at += 4;
			const got = pixels.at(x, y);
			for (const channel of channels) {
				compared++;
				const result = compare(
					component(got, channel),
					component(expected, channel),
					check.tolerance,
				);
				worst = Math.max(worst, result.error);
				if (result.off) {
					off++;
					if (misses.length < 5) {
						misses.push(
							`(${String(x)}, ${String(y)}) channel ${String(channel)}: ${String(got[channel])}, cpu ${String(expected[channel])}`,
						);
					}
				}
			}
		}
	}
	if (compared === 0) throw new Error("cpu check compared no pixels");
	if (off / compared > check.maxOff) {
		throw new Error(
			`cpu: ${String(off)} of ${String(compared)} values off, ${misses.join("; ")}`,
		);
	}
	return {
		summary: `cpu max error ${shown(worst)} (${String(off)} off)`,
		error: worst,
	};
}

/** The motion of the pixel at (x, y) in pixels, y down, at the pixel's centre. */
function motionAt(motion: Motion, x: number, y: number, { width, height }: Size): [number, number] {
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

/** The flow the drawn red and green give, against `motion`, over the pixels clear of the edges by `margin`. */
function checkFlow(check: CheckOf<"flow">, pixels: Pixels, size: Size): CheckResult {
	const { width, height } = size;
	const errors: number[] = [];
	for (let y = check.margin; y < height - check.margin; y++) {
		for (let x = check.margin; x < width - check.margin; x++) {
			const [u, v] = pixels.at(x, y);
			const [dx, dy] = motionAt(check.motion, x + 0.5, y + 0.5, size);
			const error = Math.hypot(u * width - dx, -v * height - dy);
			errors.push(Number.isFinite(error) ? error : Infinity);
		}
	}
	if (errors.length === 0) throw new Error("flow check has no pixels clear of the margin");
	const mean = errors.reduce((sum, e) => sum + e, 0) / errors.length;
	const bad = errors.filter((e) => e > 1).length / errors.length;
	if (!(mean <= check.maxMean)) {
		throw new Error(`flow: mean error ${shown(mean)} px, over ${String(check.maxMean)}`);
	}
	if (bad > check.maxOff) {
		throw new Error(
			`flow: ${shown(bad)} of pixels off by over a pixel, over ${String(check.maxOff)}`,
		);
	}
	return { summary: `flow mean error ${shown(mean)} px (${shown(bad)} off)` };
}

/** What an image or zero check compares, with the picture's size known from its region. */
type PictureCheck = Pick<CheckOf<"image">, "region" | "maxMean" | "maxError"> & {
	relativeError?: number;
};

function checkImage(
	check: PictureCheck,
	expected: Float32Array,
	pixels: Pixels,
	size: Size,
): CheckResult {
	const region = check.region ?? { x: 0, y: 0, ...size };
	if (expected.length !== region.width * region.height * 4) {
		throw new Error(
			`the picture doesn't hold the region's ${String(region.width * region.height)} pixels`,
		);
	}
	let sum = 0;
	let compared = 0;
	let worst = 0;
	for (let y = 0; y < region.height; y++) {
		for (let x = 0; x < region.width; x++) {
			const got = pixels.at(region.x + x, region.y + y);
			let error: number | undefined;
			for (let channel = 0; channel < 4; channel++) {
				const want = expected[(y * region.width + x) * 4 + channel] ?? NaN;
				if (Number.isNaN(want)) continue;
				const diff = Math.abs(component(got, channel) - want);
				const excess =
					diff -
					Math.max(
						0,
						(check.relativeError ?? 0) * Math.abs(want) - (check.maxError ?? 0),
					);
				error = Math.max(error ?? 0, Number.isNaN(diff) ? Infinity : excess);
			}
			if (error === undefined) continue;
			compared++;
			sum += error;
			worst = Math.max(worst, error);
		}
	}
	if (compared === 0) throw new Error("image check compared no pixels");
	const mean = sum / compared;
	if (check.maxMean !== undefined && !(mean <= check.maxMean)) {
		throw new Error(`image: mean error ${shown(mean)}, over ${String(check.maxMean)}`);
	}
	if (check.maxError !== undefined && !(worst <= check.maxError)) {
		throw new Error(`image: error ${shown(worst)}, over ${String(check.maxError)}`);
	}
	return { summary: `image mean error ${shown(mean)}, max ${shown(worst)}`, error: worst };
}
