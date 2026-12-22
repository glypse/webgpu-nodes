import type { FrameEvaluator } from "../../wasm/core_wasm.js";
import type { VideoPlayback } from "../generated/VideoPlayback";
import { core } from "./init";
import type {
	FrameArg,
	FrameDependencies,
	FrameEnv,
	FrameRef,
	FrameStep,
	PassDecl,
	PlanNode,
	Size,
	TextureSize,
} from "./plan";
import type { FrameProgram } from "./render-plan";

export * from "./plan";

/** The passes of `nodes` in the order they run: a loop's start, then its body, then its next. */
export function planPasses(nodes: readonly PlanNode[]): PassDecl[] {
	return nodes.flatMap((node) => {
		if (node.kind === "copy") return [];
		return node.kind === "loop"
			? [...planPasses(node.start), ...planPasses(node.body), ...planPasses(node.next)]
			: [node];
	});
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

/**
 * Rounds up, ignoring the error of products like `1000 * 0.1`. Frame values
 * come from f32 arithmetic, so the slack scales with the value.
 */
function pixels(value: number, max: number): number {
	return Math.min(Math.max(1, Math.ceil(value - Math.max(1e-6, Math.abs(value) * 1e-6))), max);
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
	const arg = (value: FrameArg): number => {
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
		default:
			return undefined;
	}
}

/** A frame program from its JSON form, for tests: plans carry their own. */
export function frameProgramOf(steps: readonly FrameStep[]): FrameProgram {
	return core().FrameProgram.fromJson(JSON.stringify({ steps }));
}

/** The loops and textures the values `refs` of `program` depend on. */
export function frameDependencies(
	program: FrameProgram,
	refs: Iterable<FrameRef>,
): FrameDependencies {
	const found = JSON.parse(program.dependencies(JSON.stringify([...refs]))) as {
		loops: string[];
		textures: string[];
		blocks: string[];
	};
	return {
		loops: new Set(found.loops),
		textures: new Set(found.textures),
		blocks: new Set(found.blocks),
	};
}

/**
 * The values of a frame program for one frame, evaluated when first read.
 * `component` reads one number of a value without allocating.
 */
export type FrameValues = {
	arg(arg: FrameArg): number;
	/** Component `i` of the value of `ref`, 0 past its end. */
	component(ref: FrameRef, i: number): number;
	/**
	 * Evaluates `refs` together, in one call to the core, unless they are
	 * already. Pass the same array each time: what it needs is found once.
	 */
	prepare(refs: readonly FrameRef[]): void;
};

/** The input layout `FrameProgram.layout` reports, as its evaluators read their inputs. */
type FrameLayout = {
	inputs: number;
	loops: string[];
	textures: string[];
	blocks: string[];
	uniforms: { name: string; components: number }[];
};

/** References evaluated together: their slots, and the loops and textures they read, by input index. */
type Group = { slots: Uint32Array; loops: number[]; textures: number[]; blocks: number[] };

/**
 * A program's layout and its evaluator, with what's known of the references
 * read so far. Each value is kept in `values` at its slot, with the id of the
 * `FrameValues` it was evaluated for in `owners`, so a slot is written once per evaluation.
 */
type ProgramEvaluator = {
	program: FrameProgram;
	layout: FrameLayout;
	loopIndex: Map<string, number>;
	textureIndex: Map<string, number>;
	blockIndex: Map<string, number>;
	inputs: Float32Array;
	/** The uniforms `inputs` holds, so they're written again only when they change. */
	uniforms: FrameEnv["uniforms"] | null;
	evaluator: FrameEvaluator;
	width: number;
	slots: Map<string, number>;
	groups: WeakMap<object, Group>;
	values: Float32Array;
	owners: Uint32Array;
	scratch: Float32Array;
	/** Set while `inputs` is being written. */
	writing: boolean;
};

const PROGRAMS = new WeakMap<FrameProgram, ProgramEvaluator>();

const FREED = new WeakSet<FrameProgram>();

/**
 * Frees a frame program and its evaluator. A plan's program holds the whole
 * plan in the core, which JS garbage collection wouldn't free soon enough: a
 * JS heap that barely grows doesn't trigger it, while each plan of a large
 * project holds megabytes of WASM memory. Freeing it twice does nothing.
 */
export function freeFrameProgram(program: FrameProgram) {
	if (FREED.has(program)) return;
	FREED.add(program);
	PROGRAMS.get(program)?.evaluator.free();
	PROGRAMS.delete(program);
	program.free();
}

/** Ids of `FrameValues`, so a value in a slot is known to be its own. Zero is no one's. */
let nextValuesId = 1;

function programEvaluator(program: FrameProgram): ProgramEvaluator {
	const known = PROGRAMS.get(program);
	if (known) return known;
	const layout = JSON.parse(program.layout()) as FrameLayout;
	const evaluator = program.evaluator();
	const made: ProgramEvaluator = {
		program,
		layout,
		loopIndex: new Map(layout.loops.map((id, i) => [id, i])),
		textureIndex: new Map(layout.textures.map((id, i) => [id, i])),
		blockIndex: new Map(layout.blocks.map((id, i) => [id, i])),
		inputs: new Float32Array(layout.inputs),
		uniforms: null,
		evaluator,
		width: evaluator.slotWidth,
		slots: new Map(),
		groups: new WeakMap(),
		values: new Float32Array(0),
		owners: new Uint32Array(0),
		scratch: new Float32Array(0),
		writing: false,
	};
	PROGRAMS.set(program, made);
	return made;
}

function slotOf(program: ProgramEvaluator, ref: FrameRef): number {
	const key = `${String(ref.step)}:${ref.output}:${String(ref.component)}`;
	let slot = program.slots.get(key);
	if (slot === undefined) {
		slot = program.evaluator.add(JSON.stringify(ref));
		program.slots.set(key, slot);
		const count = slot + 1;
		if (program.owners.length < count) {
			const size = Math.max(count, program.owners.length * 2);
			const values = new Float32Array(size * program.width);
			values.set(program.values);
			const owners = new Uint32Array(size);
			owners.set(program.owners);
			program.values = values;
			program.owners = owners;
		}
	}
	return slot;
}

/** The group of `refs`, found once for each array (or single reference) asked for. */
function groupOf(program: ProgramEvaluator, key: object, refs: readonly FrameRef[]): Group {
	const known = program.groups.get(key);
	if (known) return known;
	const deps = JSON.parse(program.program.dependencies(JSON.stringify(refs))) as {
		loops: string[];
		textures: string[];
		blocks: string[];
	};
	const indices = (ids: string[], index: Map<string, number>) =>
		ids.flatMap((id) => {
			const i = index.get(id);
			return i === undefined ? [] : [i];
		});
	const group: Group = {
		slots: Uint32Array.from(refs, (ref) => slotOf(program, ref)),
		loops: indices(deps.loops, program.loopIndex),
		textures: indices(deps.textures, program.textureIndex),
		blocks: indices(deps.blocks, program.blockIndex),
	};
	program.groups.set(key, group);
	return group;
}

/**
 * Writes the environment into the evaluator's inputs, in the order its layout
 * gives: the loops and textures `group` reads, the others left as they are.
 * A texture whose size is unknown is marked by a NaN width, as the evaluator
 * reads it.
 */
function writeInputs(
	out: Float32Array,
	program: ProgramEvaluator,
	group: Group,
	env: FrameEnv,
	uniforms: boolean,
) {
	const { layout } = program;
	out[0] = env.time;
	out[1] = env.delta;
	out[2] = env.frame;
	out[3] = env.canvas.width;
	out[4] = env.canvas.height;
	out[5] = env.passSize.width;
	out[6] = env.passSize.height;
	for (const i of group.loops) {
		const loop = layout.loops[i];
		out[7 + i] = (loop === undefined ? undefined : env.iteration?.(loop)) ?? Number.NaN;
	}
	const textures = 7 + layout.loops.length;
	for (const i of group.textures) {
		const texture = layout.textures[i];
		const size = texture === undefined ? undefined : env.textureSize?.(texture);
		const at = textures + 3 * i;
		out[at] = size?.width ?? Number.NaN;
		out[at + 1] = size?.height ?? 0;
		out[at + 2] = size?.levels ?? 0;
	}
	const blocks = textures + 3 * layout.textures.length;
	for (const i of group.blocks) {
		const block = layout.blocks[i];
		out[blocks + i] = (block === undefined ? undefined : env.blocks?.(block)) ?? 0;
	}
	if (!uniforms) return;
	let at = blocks + layout.blocks.length;
	for (const { name, components } of layout.uniforms) {
		const value = env.uniforms?.[name];
		if (typeof value === "number") {
			out[at] = value;
			for (let i = 1; i < components; i++) out[at + i] = 0;
		} else {
			for (let i = 0; i < components; i++) out[at + i] = value?.[i] ?? 0;
		}
		at += components;
	}
}

/** Evaluates the references of `group` that `id` doesn't have yet, for `env`. */
function evaluateGroup(program: ProgramEvaluator, group: Group, env: FrameEnv, id: number) {
	const { owners, width } = program;
	let missing = false;
	for (const slot of group.slots) if (owners[slot] !== id) missing = true;
	if (!missing) return;
	// Writing the inputs can read other values (a texture's size), which
	// write inputs of their own: those get their own array.
	const nested = program.writing;
	const inputs = nested ? new Float32Array(program.layout.inputs) : program.inputs;
	const uniforms = nested || program.uniforms !== env.uniforms;
	program.writing = true;
	try {
		writeInputs(inputs, program, group, env, uniforms);
	} finally {
		program.writing = nested;
	}
	if (!nested) program.uniforms = env.uniforms;
	const size = group.slots.length * width;
	if (program.scratch.length < size) program.scratch = new Float32Array(size);
	const scratch =
		program.scratch.length === size ? program.scratch : program.scratch.subarray(0, size);
	program.evaluator.evaluate(inputs, group.slots, scratch);
	const { values } = program;
	for (let i = 0; i < group.slots.length; i++) {
		const slot = group.slots[i] ?? 0;
		for (let c = 0; c < width; c++) values[slot * width + c] = scratch[i * width + c] ?? 0;
		owners[slot] = id;
	}
}

/**
 * `$core`'s `evaluateFrame` on the WASM core. The program stays in the core,
 * which evaluates the values asked for together (`prepare`), or one at a
 * time when read, with only the loops and textures they read as inputs. They
 * are kept until another `FrameValues` of the program evaluates the same.
 */
export function evaluateFrame(program: FrameProgram, env: FrameEnv): FrameValues {
	const evaluator = programEvaluator(program);
	const { width } = evaluator;
	const id = nextValuesId;
	nextValuesId = (nextValuesId % 0xffffffff) + 1;
	const offsetOf = (ref: FrameRef): number => {
		const group = groupOf(evaluator, ref, [ref]);
		const slot = group.slots[0] ?? 0;
		if (evaluator.owners[slot] !== id) evaluateGroup(evaluator, group, env, id);
		return slot * width;
	};
	const component = (ref: FrameRef, i: number): number => {
		const at = offsetOf(ref);
		const { values } = evaluator;
		return i < (values[at] ?? 0) ? (values[at + 1 + i] ?? 0) : 0;
	};
	return {
		arg: (arg) => (typeof arg === "number" ? arg : component(arg.frame, 0)),
		component,
		prepare: (refs) => {
			evaluateGroup(evaluator, groupOf(evaluator, refs, refs), env, id);
		},
	};
}
