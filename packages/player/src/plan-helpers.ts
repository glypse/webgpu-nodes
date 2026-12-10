import type { FrameArg, FrameRef, PassDecl, PlanNode, TextureSize, VideoPlayback } from "$core";

type Size = { width: number; height: number };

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
const VIDEO_TIME_TOLERANCE = 0.001;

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
