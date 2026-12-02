import type { VideoPlayback } from "../assets/assets";
import type { PassDecl, PlanNode } from "../codegen/plan";
import type {
	FrameDependencies,
	FrameEnv,
	FrameProgram,
	FrameRef,
} from "../frame/program";
import type { Size, TextureSize } from "../passes/textures";
import type { Value } from "../types/descriptors";
import { core } from "./init";

export type {
	FrameDependencies,
	FrameProgram,
	FrameRef,
	PassDecl,
	PlanNode,
	Size,
	TextureSize,
	VideoPlayback,
};

/**
 * The runtime's helpers, as `$core` exports them. Pure data helpers are
 * plain TypeScript here (they're a few lines each over plan data); the frame
 * program analysis goes to the core.
 */

export const DISPLAY_P3_FIELD = "display_p3";
export const SIMULATION_DELTA_FIELD = "simulation_delta";

/** Linear sRGB to Display P3, row-major; see `wgslMat3` for its WGSL form. */
export const SRGB_TO_DISPLAY_P3: readonly (readonly [number, number, number])[] = [
	[0.822461969, 0.177538031, 0],
	[0.033194199, 0.966805801, 0],
	[0.017082631, 0.072397441, 0.910519929],
];

/** `m` as a WGSL `mat3x3f`, whose constructor takes columns. */
export function wgslMat3(m: readonly (readonly number[])[]): string {
	const column = (i: number) => `vec3f(${m.map((row) => row[i]?.toFixed(9)).join(", ")})`;
	return `mat3x3f(${column(0)}, ${column(1)}, ${column(2)})`;
}

/** The passes of `nodes` in the order they run: a loop's start, then its body, then its next. */
export function planPasses(nodes: readonly PlanNode[]): PassDecl[] {
	return nodes.flatMap((node) =>
		node.kind === "loop"
			? [...planPasses(node.start), ...planPasses(node.body), ...planPasses(node.next)]
			: [node],
	);
}

/** How many levels a full mip chain of a texture of this size has. */
export function mipLevelCount({ width, height }: Size): number {
	return Math.floor(Math.log2(Math.max(width, height, 1))) + 1;
}

/**
 * The texels of an axis of `size` texels that texel `i` of the next level
 * takes, as a first texel and one weight for it and each after, which sum to
 * one. Even sizes take pairs; an odd size, 2m + 1, takes three for each, the
 * outer two partly. The runtime's mip shader averages with these same weights.
 */
export function mipWeights(size: number, i: number): { first: number; weights: number[] } {
	if (size === 1) return { first: 0, weights: [1] };
	if (size % 2 === 0) return { first: 2 * i, weights: [0.5, 0.5] };
	const m = (size - 1) / 2;
	return { first: 2 * i, weights: [(m - i) / size, m / size, (i + 1) / size] };
}

/** Rounds up, ignoring the error of products like `1000 * 0.1`. */
function pixels(value: number, max: number): number {
	return Math.min(Math.max(1, Math.ceil(value - 1e-6)), max);
}

/** The size a texture size resolves to, given the canvas, the resources' sizes and the frame values. */
export function resolveSize(
	size: TextureSize,
	env: {
		canvas: Size;
		resource: (id: string) => Size | undefined;
		maxDimension?: number;
		frame?: (ref: FrameRef) => number;
	},
): Size {
	const max = env.maxDimension ?? Infinity;
	const arg = (value: number | { frame: FrameRef }): number => {
		if (typeof value === "number") return value;
		if (!env.frame) throw new Error("A size reads a frame value, but none were computed.");
		return env.frame(value.frame);
	};
	if (size.kind === "pixels") {
		return { width: pixels(arg(size.width), max), height: pixels(arg(size.height), max) };
	}
	const scale = arg(size.scale);
	let base: Size | undefined = env.canvas;
	if (size.of !== "canvas") {
		base = env.resource(size.of.resource);
		if (!base) throw new Error(`Unknown resource "${size.of.resource}" in a size.`);
	}
	return {
		width: pixels(base.width * scale, max),
		height: pixels(base.height * scale, max),
	};
}

/** Slack on a video's time, so a frame that lands a hair before its start still shows it. */
export const VIDEO_TIME_TOLERANCE = 0.001;

/** The time in a video of `duration` seconds shown at project time `time`, or undefined when it isn't shown. */
export function videoTime(
	playback: VideoPlayback,
	time: number,
	duration: number,
): number | undefined {
	if (time < playback.start - VIDEO_TIME_TOLERANCE) return undefined;
	const t = (time - playback.start) * playback.speed + VIDEO_TIME_TOLERANCE;
	if (duration <= 0) return 0;
	if (t >= 0 && t < duration) return t;
	switch (playback.end) {
		case "loop":
			return ((t % duration) + duration) % duration;
		case "hold":
			return Math.min(Math.max(t, 0), duration);
		case "transparent":
			return undefined;
	}
}

/** The loops and textures the values `refs` of `program` depend on. */
export function frameDependencies(
	program: FrameProgram,
	refs: Iterable<FrameRef>,
): FrameDependencies {
	const refList = [...refs];
	const refsJson = JSON.stringify(refList);
	const evaluator = new (core().FrameEvaluator)(JSON.stringify(program), refsJson);
	try {
		const found = JSON.parse(evaluator.dependencies(refsJson)) as {
			loops: string[];
			textures: string[];
		};
		return { loops: new Set(found.loops), textures: new Set(found.textures) };
	} finally {
		evaluator.free();
	}
}

/** A frame program's value a plan reads: a number, or a step's output (its first component). */
export type FrameArg = number | { frame: FrameRef };

/** The values of a frame program for one frame, read lazily as the runtime asks for them. */
export type FrameValues = {
	ref(ref: FrameRef): Value;
	arg(arg: FrameArg): number;
};

/** The input layout `FrameEvaluator.layout` reports, as the evaluator reads its inputs. */
type FrameLayout = {
	inputs: number;
	loops: string[];
	textures: string[];
	uniforms: { name: string; components: number }[];
};

/** A program's JSON and layout, with one evaluator for each reference read so far. */
type ProgramEvaluators = {
	json: string;
	layout: FrameLayout;
	refs: Map<string, ReturnType<typeof makeEvaluator>>;
};

const PROGRAMS = new WeakMap<FrameProgram, ProgramEvaluators>();

function makeEvaluator(json: string, ref: FrameRef) {
	return new (core().FrameEvaluator)(json, JSON.stringify([ref]));
}

function programEvaluators(program: FrameProgram): ProgramEvaluators {
	const known = PROGRAMS.get(program);
	if (known) return known;
	const json = JSON.stringify(program);
	const probe = new (core().FrameEvaluator)(json, "[]");
	let layout: FrameLayout;
	try {
		layout = JSON.parse(probe.layout()) as FrameLayout;
	} finally {
		probe.free();
	}
	const made: ProgramEvaluators = { json, layout, refs: new Map() };
	PROGRAMS.set(program, made);
	return made;
}

/**
 * Writes the environment into the evaluator's inputs, in the order its layout
 * gives. A texture whose size is unknown is marked by a NaN width, as the
 * evaluator reads it.
 */
function frameInputs(layout: FrameLayout, env: FrameEnv): Float32Array {
	const inputs = new Float32Array(layout.inputs);
	inputs[0] = env.time;
	inputs[1] = env.delta;
	inputs[2] = env.frame;
	inputs[3] = env.canvas.width;
	inputs[4] = env.canvas.height;
	inputs[5] = env.passSize.width;
	inputs[6] = env.passSize.height;
	let at = 7;
	for (const loop of layout.loops) {
		inputs[at++] = env.iteration?.(loop) ?? Number.NaN;
	}
	for (const texture of layout.textures) {
		const size = env.textureSize?.(texture);
		inputs[at] = size?.width ?? Number.NaN;
		inputs[at + 1] = size?.height ?? 0;
		inputs[at + 2] = size?.levels ?? 0;
		at += 3;
	}
	for (const { name, components } of layout.uniforms) {
		const value = env.uniforms?.[name];
		const values = typeof value === "number" ? [value] : (value ?? []);
		for (let i = 0; i < components; i++) inputs[at++] = values[i] ?? 0;
	}
	return inputs;
}

/**
 * `$core`'s `evaluateFrame` on the WASM core. Each reference is evaluated on
 * its own when first read, so as in TypeScript only what it needs runs; the
 * values come back as f32.
 */
export function evaluateFrame(program: FrameProgram, env: FrameEnv): FrameValues {
	const evaluators = programEvaluators(program);
	const ref = (r: FrameRef): Value => {
		const key = JSON.stringify(r);
		let evaluator = evaluators.refs.get(key);
		if (!evaluator) {
			evaluator = makeEvaluator(evaluators.json, r);
			evaluators.refs.set(key, evaluator);
		}
		const values = evaluator.evaluate(frameInputs(evaluators.layout, env));
		const value = Array.from(values);
		return r.component === undefined ? value : [value[0] ?? 0];
	};
	return {
		ref,
		arg: (arg) => (typeof arg === "number" ? arg : (ref(arg.frame)[0] ?? 0)),
	};
}
