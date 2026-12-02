// Data the core ships with: the node registry, the standard library, the
// default settings and layout, the limits and the enumerations. The core
// answers each as JSON once; the values are read here synchronously.

import type { ColorSpace } from "../generated/ColorSpace";
import type { FrameTint } from "../generated/FrameTint";
import type { VideoEnd } from "../generated/VideoEnd";
import debugJson from "../scenes/debug.json";
import defaultJson from "../scenes/default.json";
import type { Screen } from "../screen/screen";
import type { EnumVariant, SamplerAddress, SamplerFilter, SocketType, WgslType } from "../types";
import type { BundleKind } from "./bundle";
import { core } from "./init";
import type { TextureFormat } from "./plan";
import type {
	GraphProject,
	NodeDescriptor,
	NodeType,
	ProjectSettings,
	StandardLibraryEntry,
} from "./wire";

type Limits = {
	maxCanvasSize: number;
	maxFps: number;
	maxIterations: number;
	newItemHandle: string;
	categories: string[];
	maxCases: number;
	maxPassIterations: number;
	maxDefinitions: number;
	maxNodesPerDocument: number;
	maxEdgesPerDocument: number;
	maxProjectNodes: number;
	maxChainLength: number;
	maxGroupDepth: number;
	maxListLength: number;
	maxAssets: number;
	maxIdLength: number;
	maxLabelLength: number;
	maxNoteLength: number;
	maxCodeLength: number;
	maxJsonBytes: number;
	maxBundleBytes: number;
	maxAssetSide: number;
	maxSimulationColorAttachments: number;
	maxColorAttachmentBytes: number;
};

type Constants = Limits & {
	defaultMaxIterations: number;
	layoutFrame: string;
	bundleExtensions: Record<BundleKind, string>;
	rampSettings: { interpolation: string; space: string; hue: string };
	rampInterpolations: EnumVariant[];
	rampSpaces: EnumVariant[];
	rampHues: EnumVariant[];
	floatTypes: WgslType[];
	socketTypes: SocketType[];
	commandKinds: string[];
	dynamicNodeTypes: NodeType[];
	colorSpaces: ColorSpace[];
	wgslTypes: WgslType[];
	textureFormats: TextureFormat[];
	frameTints: FrameTint[];
	samplerFilters: SamplerFilter[];
	samplerAddresses: SamplerAddress[];
	assetKinds: ("image" | "video")[];
	videoEnds: VideoEnd[];
};

const constants = JSON.parse(core().constants()) as Constants;

export const {
	maxCanvasSize: MAX_CANVAS_SIZE,
	maxFps: MAX_FPS,
	maxIterations: MAX_ITERATIONS,
	newItemHandle: NEW_ITEM_HANDLE,
	maxCases: MAX_CASES,
	maxPassIterations: MAX_PASS_ITERATIONS,
	maxDefinitions: MAX_DEFINITIONS,
	maxNodesPerDocument: MAX_NODES_PER_DOCUMENT,
	maxEdgesPerDocument: MAX_EDGES_PER_DOCUMENT,
	maxProjectNodes: MAX_PROJECT_NODES,
	maxChainLength: MAX_CHAIN_LENGTH,
	maxGroupDepth: MAX_GROUP_DEPTH,
	maxListLength: MAX_LIST_LENGTH,
	maxAssets: MAX_ASSETS,
	maxIdLength: MAX_ID_LENGTH,
	maxLabelLength: MAX_LABEL_LENGTH,
	maxNoteLength: MAX_NOTE_LENGTH,
	maxCodeLength: MAX_CODE_LENGTH,
	maxJsonBytes: MAX_JSON_BYTES,
	maxBundleBytes: MAX_BUNDLE_BYTES,
	maxAssetSide: MAX_ASSET_SIDE,
	maxSimulationColorAttachments: MAX_COLOR_ATTACHMENTS,
	maxColorAttachmentBytes: MAX_COLOR_ATTACHMENT_BYTES,
} = constants;

/** The node categories, in menu order. */
export const NODE_CATEGORIES: readonly string[] = constants.categories;
export const COMMAND_KINDS: readonly string[] = constants.commandKinds;
export const COLOR_SPACES: readonly ColorSpace[] = constants.colorSpaces;
export const WGSL_TYPES: readonly WgslType[] = constants.wgslTypes;
export const TEXTURE_FORMATS: readonly TextureFormat[] = constants.textureFormats;
export const FRAME_TINTS: readonly FrameTint[] = constants.frameTints;
export const SAMPLER_FILTERS: readonly SamplerFilter[] = constants.samplerFilters;
export const SAMPLER_ADDRESSES: readonly SamplerAddress[] = constants.samplerAddresses;
export const ASSET_KINDS: readonly ("image" | "video")[] = constants.assetKinds;
export const VIDEO_ENDS: readonly VideoEnd[] = constants.videoEnds;

/** The number of steps a repeat zone runs when it isn't given a count. */
export const DEFAULT_MAX_ITERATIONS: number = constants.defaultMaxIterations;
export const LAYOUT_FRAME: string = constants.layoutFrame;
export const BUNDLE_EXTENSIONS: Readonly<Record<BundleKind, string>> = constants.bundleExtensions;
export const RAMP_INTERPOLATION: string = constants.rampSettings.interpolation;
export const RAMP_SPACE: string = constants.rampSettings.space;
export const RAMP_HUE: string = constants.rampSettings.hue;
export const RAMP_INTERPOLATIONS: readonly EnumVariant[] = constants.rampInterpolations;
export const RAMP_SPACES: readonly EnumVariant[] = constants.rampSpaces;
export const RAMP_HUES: readonly EnumVariant[] = constants.rampHues;
export const FLOAT_TYPES: readonly WgslType[] = constants.floatTypes;
export const SOCKET_TYPES: readonly SocketType[] = constants.socketTypes;

const registry = JSON.parse(core().nodeRegistry()) as NodeDescriptor[];

/** The node types the core registers, with their descriptors. */
export const nodeRegistry: Readonly<Record<NodeType, NodeDescriptor>> = Object.fromEntries(
	registry.map((descriptor) => [descriptor.type, descriptor]),
);

/** Every node type a project may hold: the registered ones, then the boundary and zone types the core sends apart. */
export const DYNAMIC_NODE_TYPES: readonly NodeType[] = constants.dynamicNodeTypes;

export const NODE_TYPES: readonly NodeType[] = [
	...registry.map((descriptor) => descriptor.type),
	...DYNAMIC_NODE_TYPES,
];

export const standardLibrary = JSON.parse(core().standardLibrary()) as StandardLibraryEntry[];

export function defaultSettings(): ProjectSettings {
	return JSON.parse(core().defaultSettings()) as ProjectSettings;
}

export function defaultScreen(): Screen {
	return JSON.parse(core().defaultScreen()) as Screen;
}

/** The project a new file starts from, and a debugging scene. */
export const defaultScene = defaultJson as GraphProject;
export const debugScene = debugJson as GraphProject;
