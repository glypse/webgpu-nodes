import * as v from "valibot";

import { COLOR_SPACES, SOCKET_TYPES } from "./static";

const Finite = v.pipe(v.number(), v.finite());
const Count = v.pipe(v.number(), v.integer(), v.minValue(0));

/**
 * A number as JSON can't always hold one: an f32 result may be NaN, an
 * infinity or a negative zero, and which one is the behaviour being pinned.
 */
export const ExactNumberSchema = v.union([
	v.number(),
	v.picklist(["NaN", "Infinity", "-Infinity", "-0"]),
]);
export type ExactNumber = v.InferOutput<typeof ExactNumberSchema>;

export function exactNumber(x: ExactNumber): number {
	if (typeof x === "number") return x;
	return x === "NaN" ? NaN : x === "Infinity" ? Infinity : x === "-Infinity" ? -Infinity : -0;
}

const SizeSchema = v.object({ width: Count, height: Count });

/** One person's one set of a tracker, as a host's tracking gives it: each point `[x, y, depth, confidence, seen, metres x, y, z]`, or one number for an expression. */
const TrackedSetSchema = v.object({
	/** Its place in the plan's tracker list. */
	tracker: Count,
	person: Count,
	set: v.picklist(["body", "lefthand", "righthand", "face", "expression"]),
	points: v.array(v.array(Finite)),
});

const FrameInputsSchema = v.object({
	time: Finite,
	delta: Finite,
	frame: Count,
	/** The live values the host gives this frame, by name (`cursor.x`); the rest are their defaults. */
	live: v.optional(v.record(v.string(), Finite)),
	/** The points the host's tracking gives this frame; a set not given keeps what it had. */
	tracking: v.optional(v.array(TrackedSetSchema)),
});
export type FixtureFrame = v.InferOutput<typeof FrameInputsSchema>;

/** Pixel x, y of rows top first; UV is `((x + 0.5) / width, 1 - (y + 0.5) / height)`. */
const RegionSchema = v.object({ x: Count, y: Count, width: Count, height: Count });

/** Both must be exceeded for a value to be off: `|a - b| > abs && |a - b| > rel * |b|`. */
const ToleranceSchema = v.object({ abs: Finite, rel: v.optional(Finite, 0) });
export type Tolerance = v.InferOutput<typeof ToleranceSchema>;

/** Channels compared, of RGBA: all four when absent. */
const ChannelsSchema = v.optional(v.array(v.pipe(Count, v.maxValue(3))));

/** Which frame of `frames` a check reads: the last when absent. */
const FrameIndexSchema = v.optional(Count);

const PixelsCheckSchema = v.object({
	kind: v.literal("pixels"),
	frame: FrameIndexSchema,
	tolerance: ToleranceSchema,
	/** `null` components are not compared. */
	pixels: v.array(
		v.object({
			x: Count,
			y: Count,
			rgba: v.tuple([
				v.nullable(ExactNumberSchema),
				v.nullable(ExactNumberSchema),
				v.nullable(ExactNumberSchema),
				v.nullable(ExactNumberSchema),
			]),
		}),
	),
});

/** Every pixel of `region` (every `stride`th) against the CPU evaluator of the same project and frame. */
const CpuCheckSchema = v.object({
	kind: v.literal("cpu"),
	frame: FrameIndexSchema,
	region: v.optional(RegionSchema),
	stride: v.optional(v.pipe(Count, v.minValue(1)), 1),
	channels: ChannelsSchema,
	tolerance: ToleranceSchema,
	/** The share of compared values allowed off, for outputs chaotic in their inputs (hashes, noise). */
	maxOff: v.optional(v.pipe(Finite, v.minValue(0), v.maxValue(1)), 0),
});

/** The motion of the pixel at (x, y) in pixels, y down, of a canvas of (width, height). */
const MotionSchema = v.variant("kind", [
	v.object({ kind: v.literal("translate"), dx: Finite, dy: Finite }),
	/** `(x - width / 2, y - height / 2) * rate` */
	v.object({ kind: v.literal("zoom"), rate: Finite }),
	/** `(-(y - height / 2), x - width / 2) * rate` */
	v.object({ kind: v.literal("rotate"), rate: Finite }),
	/** `inside` within `radius` of the centre, `outside` elsewhere. */
	v.object({
		kind: v.literal("disc"),
		radius: Finite,
		inside: v.tuple([Finite, Finite]),
		outside: v.tuple([Finite, Finite]),
	}),
]);
export type Motion = v.InferOutput<typeof MotionSchema>;

/**
 * The drawn red and green as a flow in UV per frame (y up), against `motion`:
 * the error of a pixel is `hypot(r * width - dx, -g * height - dy)`, over the
 * pixels `margin` clear of every edge. Off means an error over one pixel.
 */
const FlowCheckSchema = v.object({
	kind: v.literal("flow"),
	frame: FrameIndexSchema,
	motion: MotionSchema,
	margin: Count,
	maxMean: Finite,
	maxOff: v.pipe(Finite, v.minValue(0), v.maxValue(1)),
});

/**
 * The drawn pixels of `region` (the canvas when absent) against expected ones: the picture
 * `hash` names, `fixtures/assets/pictures/<hash>.rgba32f`, is little-endian f32 RGBA, rows top
 * first. A NaN component isn't compared. A pixel's error is its largest channel difference.
 */
const ImageCheckSchema = v.object({
	kind: v.literal("image"),
	frame: FrameIndexSchema,
	/** SHA-256 of the picture's bytes, hex. */
	hash: v.pipe(v.string(), v.regex(/^[0-9a-f]{64}$/)),
	region: v.optional(RegionSchema),
	/** Over the pixels with a compared component. */
	maxMean: v.optional(Finite),
	/** Of any one pixel. */
	maxError: v.optional(Finite),
	/**
	 * A channel may differ by this fraction of its expected value where that exceeds `maxError`:
	 * the allowance is the larger of the two. For values too large for half floats to hold within
	 * an absolute error.
	 */
	relativeError: v.optional(v.pipe(Finite, v.minValue(0))),
});

/**
 * The drawn pixels of `region` (the canvas when absent) against zero everywhere: a picture of
 * black and transparent needs no file, so the region gives its size.
 */
const ZeroCheckSchema = v.object({
	kind: v.literal("zero"),
	frame: FrameIndexSchema,
	region: v.optional(RegionSchema),
	/** Over the pixels with a compared component. */
	maxMean: v.optional(Finite),
	/** Of any one pixel. */
	maxError: v.optional(Finite),
});

const CheckSchema = v.variant("kind", [
	PixelsCheckSchema,
	CpuCheckSchema,
	FlowCheckSchema,
	ImageCheckSchema,
	ZeroCheckSchema,
]);
export type Check = v.InferOutput<typeof CheckSchema>;

/** Why a backend doesn't check a case or fixture: a sentence, not blank. */
const ExemptionReasonSchema = v.pipe(v.string(), v.regex(/\S/));

/**
 * The backends that don't check a case or fixture, each with its reason. It
 * still runs on the other backends.
 */
const BackendExemptionsSchema = v.object({
	webgpu: v.optional(ExemptionReasonSchema),
	webgl2: v.optional(ExemptionReasonSchema),
});

/**
 * `fixtures/gpu/<name>/expect.json`, next to `project.json` (a saved project)
 * and the files its assets name, at their `file` paths.
 */
export const GpuFixtureSchema = v.object({
	description: v.string(),
	size: SizeSchema,
	/** The target drawn to and read back. */
	format: v.optional(v.picklist(["rgba16float", "rgba32float"]), "rgba32float"),
	colorSpace: v.optional(v.picklist(COLOR_SPACES), "srgb"),
	/** Drawn in order with one compiled plan, keeping state from frame to frame. */
	frames: v.optional(v.array(FrameInputsSchema), [{ time: 0, delta: 1 / 60, frame: 0 }]),
	checks: v.array(CheckSchema),
	/** The image asset every camera of the project shows: the stand-in for the page's cameras. */
	camera: v.optional(v.string()),
	/** Measured only: drawn and timed, never failing on time. */
	timed: v.optional(v.boolean(), false),
	backends: v.optional(BackendExemptionsSchema, {}),
	/** Set when some pixels hold whichever of several racing writes landed last, so two draws needn't agree. */
	racing: v.optional(v.boolean(), false),
});
export type GpuFixture = v.InferOutput<typeof GpuFixtureSchema>;

/**
 * What an input of the node under test is fed. `constant` is a Declare node
 * of the input's type (the node's own value when absent: `values` of `node`);
 * `uv` sweeps each component from `from` to `to` across the canvas, as
 * `from + (to - from) * t` with t being UV's x, y, 1 - x and 1 - y for the
 * components x, y, z and w. Integer and boolean inputs take the sweep
 * converted with To Int / To Uint / To Bool.
 */
const FeedSchema = v.variant("kind", [
	v.object({ kind: v.literal("constant"), value: v.array(ExactNumberSchema) }),
	v.object({ kind: v.literal("uv"), from: Finite, to: Finite }),
]);
export type Feed = v.InferOutput<typeof FeedSchema>;

/** The node under test, as a project node's data gives it. */
const NodeSetupSchema = v.object({
	types: v.optional(v.record(v.string(), v.picklist(SOCKET_TYPES))),
	settings: v.optional(v.record(v.string(), v.string())),
	values: v.optional(v.record(v.string(), v.union([Finite, v.boolean()]))),
	/**
	 * Other node data, merged in as it is: a curve's points, an index switch's
	 * `cases`, a color ramp's stops. Checked against the graph schema when built.
	 */
	data: v.optional(v.record(v.string(), v.unknown())),
	colorSpace: v.optional(v.picklist(COLOR_SPACES)),
});

/** Why a backend doesn't check a case: a sentence, not blank. */

/**
 * An exact behaviour: the node fed constants (several links on one input for
 * one that takes a list), and what `output` must be on both the CPU and the GPU.
 */
const NodeCaseSchema = v.object({
	...NodeSetupSchema.entries,
	note: v.optional(v.string()),
	inputs: v.record(v.string(), v.array(v.array(ExactNumberSchema))),
	output: v.string(),
	expect: v.array(ExactNumberSchema),
	/** Exact when absent. */
	tolerance: v.optional(ToleranceSchema),
	backends: v.optional(BackendExemptionsSchema, {}),
});

/**
 * The node fed `inputs` across a canvas, the GPU drawing `output` as the CPU
 * evaluates it. A list of feeds gives an input several links, one per feed, for
 * inputs that take a list of operands.
 */
const NodeSweepSchema = v.object({
	...NodeSetupSchema.entries,
	note: v.optional(v.string()),
	inputs: v.record(v.string(), v.union([FeedSchema, v.array(FeedSchema)])),
	output: v.string(),
	tolerance: ToleranceSchema,
	maxOff: v.optional(v.pipe(Finite, v.minValue(0), v.maxValue(1)), 0),
	/** Compares every `stride`th pixel along each axis, for outputs slow to evaluate on the CPU. */
	stride: v.optional(v.pipe(Count, v.minValue(1)), 1),
});

/**
 * `fixtures/nodes/<node>.json`: the agreement table of a node type, or of a
 * standard-library group by its id, whose inputs and outputs are then named
 * by their labels.
 */
export const NodeTableSchema = v.object({
	node: v.string(),
	/** Why the node isn't tested, if it isn't: no CPU implementation, needs a texture… */
	skip: v.optional(v.string()),
	/** What the table's tolerances rest on, when that applies to every sweep. */
	note: v.optional(v.string()),
	cases: v.optional(v.array(NodeCaseSchema), []),
	sweeps: v.optional(v.array(NodeSweepSchema), []),
});
export type NodeTable = v.InferOutput<typeof NodeTableSchema>;

/**
 * `fixtures/compatibility/<name>/expect.json`, next to `project.json`: the
 * report `compatibility` gives for the project, in the order the core gives
 * it. A project nothing keeps from any target has none.
 */
export const CompatibilityFixtureSchema = v.object({
	description: v.string(),
	incompatibilities: v.array(
		v.object({
			target: v.picklist(["webgl2", "component"]),
			requirement: v.variant("kind", [
				v.object({ kind: v.literal("colorTargets"), count: Count }),
				v.object({ kind: v.literal("wgslBuiltin"), name: v.string() }),
				v.object({ kind: v.literal("editorOnly") }),
				v.object({ kind: v.literal("compute") }),
				v.object({ kind: v.literal("cpuTier") }),
				v.object({ kind: v.literal("audio") }),
			]),
			nodes: v.array(v.object({ path: v.array(v.string()), node: v.string() })),
		}),
	),
});

/**
 * `fixtures/props/<name>/expect.json`, next to `project.json`: the props
 * `props()` gives the project, in the order of its root interface.
 */
export const PropsFixtureSchema = v.object({
	description: v.string(),
	props: v.array(
		v.object({
			name: v.string(),
			attribute: v.optional(v.string()),
			label: v.string(),
			type: v.variant("kind", [
				v.object({ kind: v.literal("value"), ty: v.string() }),
				v.object({ kind: v.literal("colour"), ty: v.string() }),
				v.object({
					kind: v.literal("enum"),
					variants: v.array(v.object({ name: v.string(), value: v.number() })),
				}),
			]),
			default: v.union([v.number(), v.boolean(), v.array(v.number()), v.string()]),
			min: v.optional(v.number()),
			max: v.optional(v.number()),
			binding: v.variant("kind", [
				v.object({
					kind: v.literal("uniform"),
					name: v.string(),
					components: v.number(),
				}),
				v.object({ kind: v.literal("compiled") }),
				v.object({ kind: v.literal("unused") }),
			]),
		}),
	),
});

/** Within the tolerance: off only when past both the absolute and the relative bound. */
function withinTolerance(actual: number, expected: number, tolerance: Tolerance): boolean {
	if (Object.is(actual, expected) || (Number.isNaN(actual) && Number.isNaN(expected)))
		return true;
	if (!Number.isFinite(actual) || !Number.isFinite(expected)) return false;
	const off = Math.abs(actual - expected);
	return off <= tolerance.abs || off <= tolerance.rel * Math.abs(expected);
}

export function mismatches(
	actual: readonly number[],
	expected: ExactNumber[],
	tolerance?: Tolerance,
) {
	const found: string[] = [];
	if (actual.length !== expected.length) {
		return [`${String(actual.length)} components for ${String(expected.length)} expected`];
	}
	expected.forEach((e, i) => {
		const a = actual[i];
		const want = exactNumber(e);
		if (a === undefined) return;
		const ok = tolerance ? withinTolerance(a, want, tolerance) : Object.is(a, want);
		if (!ok) found.push(`component ${String(i)}: ${String(a)}, expected ${String(want)}`);
	});
	return found;
}
