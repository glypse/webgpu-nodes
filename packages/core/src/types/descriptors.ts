import type { BufferMode } from "../generated/BufferMode";
import type { ColorMode } from "../wasm/color";
import type { TextureFormat } from "../wasm/plan";
import type { InputControl } from "./controls";
import type { SocketType } from "./values";

// ─── Handle / descriptor types ───────────────────────────────

export type HandleDef = {
	/** Stable, generated once, never changes — this is what edges/targetHandle reference. */
	id: string;
	/** User-facing, editable later, defaults to something like "Input 1". */
	label: string;
	/** The WGSL type this handle carries. */
	type: SocketType;
	/**
	 * On a group input: makes it an enum input choosing among these: a u32,
	 * or a bool edited as a checkbox (its variants being `TOGGLE_VARIANTS`).
	 */
	variants?: EnumVariant[];
	/**
	 * On an integer group input: its value is compiled in, as an enum's is,
	 * so that it can pick among textures. Editing it recompiles the shader.
	 */
	compiled?: boolean;
	/**
	 * On a group input: the variant of one of the group's enum inputs it
	 * belongs to. Group nodes show it only while that variant is picked, so
	 * each variant has its own inputs.
	 */
	owner?: InputOwner;
	/**
	 * On a group input: the types of one of the group's type variables it's
	 * shown for. Group nodes hide it (and, for an enum, its variants' inputs)
	 * while that variable has another type, so each type can have inputs of
	 * its own.
	 */
	typeOwner?: TypeOwner;
	/**
	 * On a group's enum input: the id of the type variable deciding which of
	 * its variants are offered (see `EnumVariant.types`).
	 */
	variantsBy?: string;
	/**
	 * On a numeric group input: the range its value is kept within while
	 * edited on group nodes. Linked values pass as they are.
	 */
	min?: number;
	max?: number;
	/**
	 * On a vec3f / vec4f group input: edited on group nodes as a colour
	 * (linear RGB, alpha), by a swatch opening a picker or a wheel drawn on
	 * the node, rather than a number per component.
	 */
	display?: ColorDisplay;
};

/**
 * A type a group's sockets share: each group node gives it one of `types`,
 * inferred from what's linked to those sockets (or picked on the node).
 */
export type TypeVariable = {
	/** Stable: what sockets reference, and the key a group node forces it under. */
	id: string;
	name: string;
	/** The types it may take; the first one when nothing decides. */
	types: readonly SocketType[];
};

/**
 * A type a group socket or zone item is given: a fixed one, or the type of
 * one of the group's type variables. Without one, it's inferred.
 */
export type HandleType = SocketType | { variable: string };

/**
 * A zone item's type: a group socket's. Only a simulation zone's may be a
 * texture: WGSL can't carry one through a loop, but a texture of the
 * previous frame is kept between frames.
 */
type ItemType = HandleType;

/**
 * A zone's state item: a fixed type; in a group, the type of one of its type
 * variables, so a loop carries values as wide as the group's; or, without
 * one, the type of its initial value.
 */
export type ZoneItem = Omit<HandleDef, "type"> & {
	type?: ItemType;
	/** What it's kept in, where it isn't decided by its type. */
	format?: TextureFormat;
	/**
	 * How the texture keeping it is sized: a scale of the canvas or of a
	 * texture, or pixels. The canvas' own size unless set. The numbers and
	 * the texture are inputs of the zone's input node.
	 */
	size?: "scale" | "pixels";
	/** A compute zone's buffer item: how it's written. `type` is its element. */
	buffer?: BufferMode;
};

/**
 * A socket of a group's boundary node: a handle whose type may be decided per
 * group node. An output without a type takes the type of what reaches it
 * inside; an input always has one.
 */
export type GroupHandleDef = Omit<HandleDef, "type"> & {
	type?: HandleType;
	/** On a group output: added to preview a node inside the group, and removed by the next preview. */
	viewer?: true;
};

/** The types a group's variables take for one group node, by variable id. */
export type TypeBindings = Readonly<Record<string, SocketType>>;

export const COLOR_DISPLAYS = ["swatch", "wheel"] as const;
export type ColorDisplay = (typeof COLOR_DISPLAYS)[number];

/**
 * One case of an enum. `value` is what's stored and compiled: it stays the
 * same when cases are renamed or reordered, so saved choices and links to a
 * Match node's cases keep pointing at the same case.
 */
export type EnumVariant = {
	value: number;
	label: string;
	/** The name text calls the variant, where it isn't the label in snake case. */
	key?: string;
	/**
	 * On an enum input with `variantsBy`: the types of that variable the
	 * variant is offered for, all of them without. With others, group nodes
	 * neither offer nor pick it: a value it holds then picks the first
	 * variant offered.
	 */
	types?: SocketType[];
};

/** The variants of a checkbox. */
export const TOGGLE_VARIANTS: readonly EnumVariant[] = [
	{ value: 0, label: "Off" },
	{ value: 1, label: "On" },
];

/** Variants of a group's enum input, by the input's handle id and the variants' values. */
export type InputOwner = { enumId: string; values: number[] };

/** Some of the types of a group's type variable, by the variable's id. */
export type TypeOwner = { variable: string; types: SocketType[] };

export type NodeInputDef = {
	/** Stable port identifier. Doubles as the UI handle id and the key edges reference. */
	id: string;
	label: string;
	/**
	 * The concrete WGSL types this input accepts. The first element is the
	 * default type used when nothing is connected and no user override is set.
	 *
	 * Inputs of the same "family" resolve to one concrete type across the
	 * whole node (node-wide resolution). Inputs are in the same family when
	 * their `family` keys are equal, or by default when their `types` are
	 * (see `inputFamilyKey`).
	 */
	types: readonly SocketType[];
	/**
	 * Puts the input in a family of its own choosing (see `types`), e.g. to
	 * keep apart inputs accepting the same types that resolve independently.
	 */
	family?: string;
	/**
	 * If true, every edge connected to this handle is collected.
	 * The descriptor's wgsl receives `inputs[id]` as an array of upstream vars.
	 * For non-variadic, it's always 0 or 1 elements.
	 */
	variadic?: boolean;
	/**
	 * How the input's value is edited while unlinked. Defaults to one
	 * following its resolved type (see `inputControl`).
	 */
	control?: InputControl;
	/**
	 * The input needs a value that's the same for the whole frame (a size, a
	 * count, a time): linking a value computed per pixel makes the link invalid.
	 */
	frame?: boolean;
	/**
	 * The node computes its own value when this socket is unlinked (a group
	 * node, by a Fallback node inside it), so no editor is shown for it.
	 */
	fallback?: boolean;
};

export type NodeOutputDef = {
	/** Stable port identifier. Doubles as the UI handle id and the key edges reference. */
	id: string;
	label: string;
	type: SocketType;
};

/** A user-facing enum setting shown on the node (e.g. a comparison operator). */
export type NodeSetting = {
	/** Key of the selected value in the node's `settings`. */
	key: string;
	label: string;
	/** An option with a `group` is listed under that heading; options without one are under the setting's label. */
	options: readonly { value: string; label: string; group?: string }[];
};

/**
 * A larger editor drawn in a node's body, editing the node's data. Each kind
 * has its own component in a front end.
 */
export type NodeWidget =
	| NodeColorWidget
	| NodeCurveWidget
	| NodeRampWidget
	| NodeCodeWidget
	| NodeCasesWidget
	| NodeAssetWidget
	| NodeCameraWidget
	| NodeItemsWidget;

/** A hue / saturation wheel and a value ramp, editing the values of a colour's inputs. */
export type NodeColorWidget = {
	kind: "color";
	/** The enum input picking what the components are. */
	mode: string;
	/**
	 * By that enum's variant value: what the components are and the inputs
	 * holding them, each variant having its own.
	 */
	modes: Record<string, ColorWidgetMode>;
};

/** A graph editing the node's curve (`NodeData.curve`). */
type NodeCurveWidget = { kind: "curve" };

/** A gradient editing the node's colour ramp stops (`NodeData.ramp`) and their colours. */
type NodeRampWidget = { kind: "ramp" };

/** A code editor for the node's WGSL (`NodeData.code`) and its sockets (`NodeData.sockets`). */
type NodeCodeWidget = { kind: "code" };

/** How many cases the node has (`NodeData.cases`), added and removed at the end. */
type NodeCasesWidget = { kind: "cases" };

/** The project asset of kind `media` the node reads (`NodeData.asset`), and how a video plays. */
type NodeAssetWidget = { kind: "asset"; media: "image" | "video" | "audio" };

/** The camera a Webcam reads (its `device` setting): the browser's list, with the default camera first. */
type NodeCameraWidget = { kind: "camera" };

/** The node's items (`NodeData.items`), each with a name and a format, added and removed. */
type NodeItemsWidget = { kind: "items" };

export type ColorWidgetMode = {
	space: ColorMode;
	components: readonly [string, string, string];
};

export type NodeCategory =
	| "input"
	| "math"
	| "vector"
	| "logic"
	| "integer"
	| "converter"
	| "zone"
	| "color"
	| "texture"
	| "misc"
	| "layout";

export type SamplerFilter = "linear" | "nearest";
export type SamplerAddress = "clamp" | "repeat" | "mirror";
