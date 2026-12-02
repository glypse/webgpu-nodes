import type { CurvePoint } from "../generated/CurvePoint";
import type { FrameTint } from "../generated/FrameTint";
import type { RampStop } from "../generated/RampStop";
import type { VideoPlayback } from "../generated/VideoPlayback";
import type { HandleDef, ZoneItem } from "./descriptors";
import type { SocketType } from "./values";

/** One component of an input value. */
export type ScalarValue = number | boolean;

/** Per-component values of a vector input. */
export type VectorValue = Partial<Record<"x" | "y" | "z" | "w", ScalarValue>>;

/**
 * The value an input holds while unlinked: a scalar (which fills every
 * component of a vector) or per-component values.
 */
export type InputValue = ScalarValue | VectorValue;

/** Everything a node stores. Which fields apply depends on the node type. */
export type NodeData = {
	/** The name the user gave the node, shown instead of its default one. */
	label?: string;
	/** Values of the node's unlinked inputs, by input id. */
	values?: Record<string, InputValue>;
	/** Enum settings shown on the node, by setting key. */
	settings?: Record<string, string>;
	/** Types the user forced, by type family key. */
	types?: Record<string, SocketType>;
	/** A zone output's state items. */
	items?: ZoneItem[];
	/** A zone input's partner. */
	pairedOutput?: string;
	/** A Repeat Input's iteration safety cap. */
	maxIterations?: number;
	/** A Curve's control points, sorted by x. */
	curve?: CurvePoint[];
	/** A Custom WGSL node's function body. */
	code?: string;
	/** A Custom WGSL node's sockets; their labels name them in `code`. */
	sockets?: { inputs: HandleDef[]; outputs: HandleDef[] };
	/**
	 * A Color Ramp's stops, by position. Each id is also the id of the input
	 * holding the stop's colour.
	 */
	ramp?: RampStop[];
	/** How many cases an Index Switch picks among. */
	cases?: number;
	/** A frame's note, shown under its label. */
	note?: string;
	/** A frame's colour; neutral when absent. */
	tint?: FrameTint;
	/**
	 * A reroute's links out are drawn as tags on the inputs they reach,
	 * named after the reroute, instead of in full.
	 */
	hideLinks?: boolean;
	/** Only the node's linked sockets are shown. */
	hideUnlinked?: boolean;
	/** The project asset the node reads, by id. */
	asset?: string;
	/** How a Video node plays its asset (`DEFAULT_PLAYBACK` when absent). */
	playback?: VideoPlayback;
};

/** `data` with `defaults` filled in where it has no value of its own. */
export function withDefaults(data: NodeData, defaults: NodeData): NodeData {
	return {
		...defaults,
		...data,
		...(defaults.values || data.values
			? { values: { ...defaults.values, ...data.values } }
			: {}),
		...(defaults.settings || data.settings
			? { settings: { ...defaults.settings, ...data.settings } }
			: {}),
	};
}
