// The saved project and groups files: a valibot schema of their JSON, the
// contract the Rust core reads. `schemaFiles` in `scripts/schema.ts` writes it
// as the checked-in JSON Schema, so every change here changes that file.

import * as v from "valibot";

import { COLOR_MODES } from "../color/modes";
import { FiniteSchema, IdSchema, LabelSchema, listOf } from "../graph/limits";
import { ScreenSchema, ViewportSchema } from "../screen/schema";
import { COLOR_DISPLAYS, type NodeWidget } from "../types/descriptors";
import {
	ASSET_KINDS,
	COLOR_SPACES,
	defaultSettings,
	FRAME_TINTS,
	MAX_ASSET_SIDE,
	MAX_ASSETS,
	MAX_CANVAS_SIZE,
	MAX_CASES,
	MAX_CODE_LENGTH,
	MAX_DEFINITIONS,
	MAX_EDGES_PER_DOCUMENT,
	MAX_FPS,
	MAX_ID_LENGTH,
	MAX_ITERATIONS,
	MAX_NODES_PER_DOCUMENT,
	MAX_NOTE_LENGTH,
	NODE_TYPES,
	TEXTURE_FORMATS,
	VIDEO_ENDS,
	WGSL_TYPES,
} from "./static";

/** The curve point kinds the saved format names. */
const CURVE_POINT_KINDS = ["vector", "free", "aligned", "mirrored"] as const;

export const SOCKET_TYPES = [...WGSL_TYPES, "texture"] as const;

/** Where a project bundle keeps each kind's files. */
const ASSET_FOLDERS: Record<"image" | "video", string> = {
	image: "assets/images",
	video: "assets/videos",
};

/** A file's name in its folder: its asset's id, then the extension `assetFile` kept, if any. */
const FILE_NAME = /^[A-Za-z0-9_-]+(\.[a-z0-9]{1,8})?$/;

const EXTENSION = /^\.[a-z0-9]{1,8}$/;

const MIME = /^(image|video)\/[a-z0-9][a-z0-9.+-]*$/;

/** Images that are documents: opened as one, an SVG runs its scripts. */
const DOCUMENT_MIMES = new Set(["image/svg+xml"]);

const AssetSideSchema = v.pipe(
	FiniteSchema,
	v.integer(),
	v.minValue(1),
	v.maxValue(MAX_ASSET_SIDE),
);

const AssetFields = {
	id: v.pipe(v.string(), v.maxLength(MAX_ID_LENGTH), v.regex(/^[A-Za-z0-9_-]+$/)),
	/** Shown to the user; the file's name without its extension when imported. */
	name: LabelSchema,
	/** The file's path in the project bundle (see `assetFile`). */
	file: v.pipe(v.string(), v.check(isAssetPath)),
	mime: v.string(),
	bytes: v.pipe(FiniteSchema, v.integer(), v.minValue(0)),
	/** SHA-256 of the file, hex: importing the same file twice reuses the asset. */
	hash: v.pipe(v.string(), v.regex(/^[0-9a-f]{64}$/)),
	width: AssetSideSchema,
	height: AssetSideSchema,
};

const AssetSchema = v.pipe(
	v.variant("kind", [
		v.object({ kind: v.literal("image"), ...AssetFields }),
		v.object({
			kind: v.literal("video"),
			...AssetFields,
			/** Seconds. */
			duration: v.pipe(FiniteSchema, v.minValue(0)),
			/** Frames per second, averaged for a variable frame rate. */
			frameRate: v.pipe(FiniteSchema, v.minValue(0)),
		}),
	]),
	v.check(
		({ kind, id, file }) => assetFile(kind, id, file) === file,
		"An asset's file is named after it.",
	),
	v.check(({ kind, mime }) => assetKindOf(mime) === kind, "An asset's file is of its kind."),
);

/**
 * The bundle path of an asset's file: named by id, so names never collide
 * and renaming an asset never moves its file.
 */
function assetFile(kind: "image" | "video", id: string, filename: string): string {
	const dot = filename.lastIndexOf(".");
	const extension = dot > 0 ? filename.slice(dot).toLowerCase() : "";
	return `${ASSET_FOLDERS[kind]}/${id}${EXTENSION.test(extension) ? extension : ""}`;
}

/**
 * Whether `path` is one `assetFile` gives. Bundle paths come from files, and
 * end up as zip entries: anything else could stand for the bundle's JSON, or
 * lead out of the folder it's extracted to.
 */
function isAssetPath(path: string): boolean {
	return Object.values(ASSET_FOLDERS).some(
		(folder) => path.startsWith(`${folder}/`) && FILE_NAME.test(path.slice(folder.length + 1)),
	);
}

/** The kind of asset a file of `mime` type makes, if any. */
function assetKindOf(mime: string): "image" | "video" | undefined {
	if (!MIME.test(mime) || DOCUMENT_MIMES.has(mime)) return undefined;
	return mime.startsWith("image/") ? "image" : "video";
}

const VideoPlaybackSchema = v.object({
	/** Project seconds at which the video's first frame shows. */
	start: FiniteSchema,
	/** Video seconds per project second. */
	speed: FiniteSchema,
	end: v.picklist(VIDEO_ENDS),
});

const CanvasSizeSchema = v.pipe(
	FiniteSchema,
	v.integer(),
	v.minValue(1),
	v.maxValue(MAX_CANVAS_SIZE),
);

const ProjectSettingsSchema = v.object({
	canvas: v.object({
		width: CanvasSizeSchema,
		height: CanvasSizeSchema,
		/** Render at the preview's size rather than `width` × `height` (which are kept for later). */
		followPreview: v.boolean(),
	}),
	timing: v.object({
		fps: v.pipe(FiniteSchema, v.minValue(1), v.maxValue(MAX_FPS)),
		/** Draw on every display refresh, time following the wall clock, rather than at `fps`. */
		realtime: v.boolean(),
	}),
	/** The colour space frames are presented and exported in. */
	colorSpace: v.picklist(COLOR_SPACES),
});

/** WGSL words a socket can't be named, as they'd clash with the language. */
const RESERVED = new Set([
	"alias",
	"bitcast",
	"bool",
	"break",
	"case",
	"const",
	"const_assert",
	"continue",
	"continuing",
	"default",
	"diagnostic",
	"discard",
	"else",
	"enable",
	"f16",
	"f32",
	"false",
	"fn",
	"for",
	"i32",
	"if",
	"let",
	"loop",
	"override",
	"requires",
	"return",
	"struct",
	"switch",
	"true",
	"u32",
	"var",
	"while",
]);

/**
 * Whether `name` can name a socket: a WGSL identifier (no leading `__`, which
 * WGSL reserves) that isn't a keyword or a type.
 */
function isSocketName(name: string): boolean {
	return (
		/^[A-Za-z_][A-Za-z0-9_]*$/.test(name) &&
		name !== "_" &&
		!name.startsWith("__") &&
		!RESERVED.has(name) &&
		!/^(vec[234]|mat[234]x[234])[fhiu]?$/.test(name)
	);
}

function isRampStopId(id: string): boolean {
	return /^stop-\d{1,9}$/.test(id);
}

const PositionSchema = v.object({
	x: FiniteSchema,
	y: FiniteSchema,
});

const GroupSchema = v.object({
	definitionRef: IdSchema,
	locked: v.boolean(),
});

const TypeOwnerSchema = v.object({
	variable: IdSchema,
	types: listOf(v.picklist(WGSL_TYPES)),
});

const HandleFields = {
	id: IdSchema,
	label: LabelSchema,
	variants: v.optional(
		listOf(
			v.object({
				value: FiniteSchema,
				label: LabelSchema,
				types: v.optional(listOf(v.picklist(WGSL_TYPES))),
			}),
		),
	),
	compiled: v.optional(v.boolean()),
	owner: v.optional(v.object({ enumId: IdSchema, value: FiniteSchema })),
	typeOwner: v.optional(TypeOwnerSchema),
	variantsBy: v.optional(IdSchema),
	min: v.optional(FiniteSchema),
	max: v.optional(FiniteSchema),
	display: v.optional(v.picklist(COLOR_DISPLAYS)),
};

const HandleSchema = v.object({ ...HandleFields, type: v.picklist(WGSL_TYPES) });

const HandleTypeSchema = v.union([
	v.picklist(SOCKET_TYPES),
	v.strictObject({ variable: IdSchema }),
]);

const ZoneItemSchema = v.object({
	...HandleFields,
	type: v.optional(HandleTypeSchema),
	format: v.optional(v.picklist(TEXTURE_FORMATS)),
	size: v.optional(v.picklist(["scale", "pixels"])),
});

const GroupHandleSchema = v.object({
	...HandleFields,
	viewer: v.optional(v.literal(true)),
	type: v.optional(HandleTypeSchema),
});

const TypeVariableSchema = v.object({
	id: IdSchema,
	name: LabelSchema,
	types: listOf(v.picklist(WGSL_TYPES)),
});

const Vec2Schema = v.object({ x: FiniteSchema, y: FiniteSchema });

const CurvePointSchema = v.object({
	x: FiniteSchema,
	y: FiniteSchema,
	kind: v.picklist(CURVE_POINT_KINDS),
	left: Vec2Schema,
	right: Vec2Schema,
});

const RampStopSchema = v.object({
	id: v.pipe(IdSchema, v.check(isRampStopId)),
	position: FiniteSchema,
});

const ScalarValueSchema = v.union([FiniteSchema, v.boolean()]);

const InputValueSchema = v.union([
	ScalarValueSchema,
	v.strictObject({
		x: v.optional(ScalarValueSchema),
		y: v.optional(ScalarValueSchema),
		z: v.optional(ScalarValueSchema),
		w: v.optional(ScalarValueSchema),
	}),
]);

/** A Custom WGSL node's sockets, whose labels are written into its shader as they are. */
const CustomSocketsSchema = v.pipe(
	v.strictObject({ inputs: listOf(HandleSchema), outputs: listOf(HandleSchema) }),
	v.check(({ inputs, outputs }) => {
		const labels = [...inputs, ...outputs].map((s) => s.label);
		return labels.every(isSocketName) && new Set(labels).size === labels.length;
	}, "Every socket needs a WGSL name of its own."),
);

const NodeDataSchema = v.strictObject({
	label: v.optional(LabelSchema),
	values: v.optional(v.record(IdSchema, InputValueSchema)),
	settings: v.optional(v.record(IdSchema, LabelSchema)),
	types: v.optional(v.record(IdSchema, v.picklist(SOCKET_TYPES))),
	items: v.optional(listOf(ZoneItemSchema)),
	pairedOutput: v.optional(IdSchema),
	maxIterations: v.optional(
		v.pipe(FiniteSchema, v.integer(), v.minValue(0), v.maxValue(MAX_ITERATIONS)),
	),
	cases: v.optional(v.pipe(FiniteSchema, v.integer(), v.minValue(1), v.maxValue(MAX_CASES))),
	curve: v.optional(listOf(CurvePointSchema)),
	ramp: v.optional(
		v.pipe(
			listOf(RampStopSchema),
			v.check(
				(stops) => new Set(stops.map((s) => s.id)).size === stops.length,
				"Every ramp stop needs an id of its own.",
			),
		),
	),
	code: v.optional(v.pipe(v.string(), v.maxLength(MAX_CODE_LENGTH))),
	sockets: v.optional(CustomSocketsSchema),
	note: v.optional(v.pipe(v.string(), v.maxLength(MAX_NOTE_LENGTH))),
	tint: v.optional(v.picklist(FRAME_TINTS)),
	hideLinks: v.optional(v.boolean()),
	hideUnlinked: v.optional(v.boolean()),
	asset: v.optional(IdSchema),
	playback: v.optional(VideoPlaybackSchema),
});

const GraphDocumentNodeSchema = v.object({
	id: IdSchema,
	type: v.picklist(NODE_TYPES),
	data: NodeDataSchema,
	position: PositionSchema,
	group: v.optional(GroupSchema),
	frame: v.optional(IdSchema),
});

const GraphDocumentEdgeSchema = v.object({
	id: IdSchema,
	source: IdSchema,
	target: IdSchema,
	sourceHandle: IdSchema,
	targetHandle: IdSchema,
});

export const GraphDocumentSchema = v.object({
	nodes: v.pipe(v.array(GraphDocumentNodeSchema), v.maxLength(MAX_NODES_PER_DOCUMENT)),
	edges: v.pipe(v.array(GraphDocumentEdgeSchema), v.maxLength(MAX_EDGES_PER_DOCUMENT)),
	label: v.optional(LabelSchema),
	locked: v.optional(v.boolean()),
	viewport: v.optional(ViewportSchema),
	typeVariables: v.optional(listOf(TypeVariableSchema)),
	inputs: v.optional(listOf(GroupHandleSchema)),
	outputs: v.optional(listOf(GroupHandleSchema)),
	defaults: v.optional(v.record(IdSchema, InputValueSchema)),
});

export const GraphProjectSchema = v.object({
	definitions: v.pipe(
		v.record(IdSchema, GraphDocumentSchema),
		v.check((definitions) => Object.keys(definitions).length <= MAX_DEFINITIONS),
	),
	settings: v.optional(ProjectSettingsSchema, defaultSettings),
	layout: v.optional(ScreenSchema),
	assets: v.optional(v.pipe(v.array(AssetSchema), v.maxLength(MAX_ASSETS))),
});

/**
 * Groups exported to be imported into other projects (see
 * `GraphModel.exportGroups`): each with the user groups it nests, and the
 * assets they read.
 */
export const GroupsFileSchema = v.object({
	groups: v.pipe(
		v.array(
			v.object({
				id: IdSchema,
				label: LabelSchema,
				category: LabelSchema,
				dependencies: v.pipe(v.array(IdSchema), v.maxLength(MAX_DEFINITIONS)),
				definition: GraphDocumentSchema,
			}),
		),
		v.maxLength(MAX_DEFINITIONS),
	),
	assets: v.pipe(v.array(AssetSchema), v.maxLength(MAX_ASSETS)),
});

export type GroupsFile = v.InferOutput<typeof GroupsFileSchema>;

/** Every kind of `NodeWidget`, by its `kind`. */
export const NodeWidgetSchema = v.variant("kind", [
	v.object({
		kind: v.literal("color"),
		mode: v.string(),
		modes: v.record(
			v.string(),
			v.object({
				space: v.picklist(COLOR_MODES),
				components: v.tuple([v.string(), v.string(), v.string()]),
			}),
		),
	}),
	v.object({ kind: v.literal("curve") }),
	v.object({ kind: v.literal("ramp") }),
	v.object({ kind: v.literal("code") }),
	v.object({ kind: v.literal("cases") }),
	v.object({ kind: v.literal("asset"), media: v.picklist(ASSET_KINDS) }),
	v.object({ kind: v.literal("items") }),
]) satisfies v.GenericSchema<unknown, NodeWidget>;
