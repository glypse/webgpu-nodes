// Shapes of what the WASM core writes and the editor mirrors. Types only: the
// core computes every value, so none of these carry behaviour.

import type { ColorSpace } from "../generated/ColorSpace";
import type { ProjectSettings } from "../generated/ProjectSettings";
import type { Viewport } from "../generated/Viewport";
import type { Result } from "../result";
import type { Screen } from "../screen/screen";
import type {
	GroupHandleDef,
	InputValue,
	NodeData,
	NodeInputDef,
	NodeOutputDef,
	NodeSetting,
	NodeWidget,
	SocketType,
	TypeBindings,
	TypeVariable,
} from "../types";

/** A file the project uses; its bytes live outside the model. */
export type Asset = {
	id: string;
	name: string;
	file: string;
	mime: string;
	bytes: number;
	/** SHA-256 of the file, hex. */
	hash: string;
	width: number;
	height: number;
} & (
	| { kind: "image" }
	| { kind: "video"; duration: number; frameRate: number }
	| { kind: "audio"; channels: number; duration: number }
);

export type { ColorSpace, ProjectSettings, Viewport };
export type { CurvePoint } from "../generated/CurvePoint";
export type { FrameTint } from "../generated/FrameTint";
export type { Point } from "../generated/Point";
export type { RampStop } from "../generated/RampStop";
export type { VideoEnd } from "../generated/VideoEnd";

export type AssetKind = Asset["kind"];

/** A JSON value, as commands and answers carry them. */
export type Json = string | number | boolean | null | Json[] | { [key: string]: Json };

/** A node type: one of the core's registered types, or a boundary or zone type. */
export type NodeType = string;

/** A value's components, as the CPU evaluator returns it. */
export type Value = number[];

export type ZoneKind = "repeat" | "simulation" | "passes" | "compute";

/** An item of a document's node list as the editor mirrors it. */
export type GraphDocumentNode = {
	id: string;
	type: NodeType;
	data: NodeData;
	position: { x: number; y: number };
	/** Present only on group-type nodes. */
	group?: { definitionRef: string; locked: boolean };
	/** The frame (a `LAYOUT_FRAME` node of the same document) the node is in. */
	frame?: string;
};

export type GraphDocumentEdge = {
	id: string;
	source: string;
	target: string;
	sourceHandle: string;
	targetHandle: string;
};

/** One level of the project: the root graph, or a group's definition. */
export type GraphDocument = {
	nodes: GraphDocumentNode[];
	edges: GraphDocumentEdge[];
	label?: string;
	locked?: boolean;
	viewport?: Viewport;
	typeVariables?: TypeVariable[];
	inputs?: GroupHandleDef[];
	outputs?: GroupHandleDef[];
	defaults?: Record<string, InputValue>;
};

/** The whole project. The root lives in `definitions[ROOT_ID]`. */
export type GraphProject = {
	definitions: Record<string, GraphDocument>;
	settings?: ProjectSettings;
	layout?: Screen;
	assets?: Asset[];
};

/** A node of a hydrated document; the editor's presentation fields are read when present. */
export type GraphNode = GraphDocumentNode & {
	deletable?: boolean;
	selected?: boolean;
	width?: number;
	height?: number;
	measured?: { width?: number; height?: number };
};

export type GraphEdge = GraphDocumentEdge & { selected?: boolean };

/** A subgraph held in memory, with its lookup indexes and metadata. */
export type HydratedGraphDocument = {
	nodes: GraphNode[];
	edges: GraphEdge[];
	nodesById: Map<string, GraphNode>;
	edgesBySource: Map<string, GraphEdge[]>;
	edgesByTarget: Map<string, GraphEdge[]>;
	label: string | undefined;
	locked: boolean;
	viewport: Viewport | undefined;
	typeVariables: TypeVariable[];
	inputs: GroupHandleDef[];
	outputs: GroupHandleDef[];
	defaults: Record<string, InputValue>;
	widget?: NodeWidget;
};

export type HydratedGraphProject = {
	definitions: Map<string, HydratedGraphDocument>;
};

/** A node type as the core's registry lists it, with the sockets and settings it starts with. */
export type NodeDescriptor = {
	type: NodeType;
	label: string;
	aliases: string[];
	category: string;
	hidden: boolean;
	dev: boolean;
	inputs: NodeInputDef[];
	outputs: NodeOutputDef[];
	defaultData: NodeData;
	settings: (NodeSetting & { options: { value: string; label: string }[] })[];
	staticOutputTypes: boolean;
};

export type StandardLibraryEntry = {
	id: string;
	version: string;
	ref: string;
	label: string;
	aliases: string[];
	category: string;
	section: string[];
	searchSection?: string;
	dependencies: string[];
	definition: GraphDocument;
	widget?: NodeWidget;
};

export type HistoryCounts = { undo: number; redo: number };

export type TypeChoice = {
	types: readonly SocketType[];
	inferable: boolean;
	forced: SocketType | undefined;
	inferred: SocketType;
};

export type PendingConnection = {
	nodeId: string;
	handleId: string;
	handleType: "source" | "target";
};

export type NodeClipboard = {
	nodes: GraphDocumentNode[];
	edges: GraphDocumentEdge[];
	from: string;
};

/** An option of one of an entry's choices: `label` names it after the entry's own. */
export type EntryOption = {
	label: string;
	data: NodeData;
	/** It's the option the entry itself is created with. */
	isDefault: boolean;
};

export type AddMenuEntry = {
	key: string;
	label: string;
	aliases: readonly string[];
	description?: string;
	heading: string;
	section?: readonly string[];
	searchSection?: string;
	kind: "node" | "group" | "zone" | "link";
	type?: NodeType;
	zone?: ZoneKind;
	definitionRef?: string;
	source?: string;
	data?: NodeData;
	choices: readonly (readonly EntryOption[])[];
	disabled: boolean;
	/** An unused user group definition, which the menu offers to delete. */
	deletable: boolean;
};

export type MenuSection = { name: string; entries: AddMenuEntry[]; sections: MenuSection[] };

export type SearchResult = {
	entry: AddMenuEntry;
	alias?: string;
	labelRanges: number[];
	aliasRanges: number[];
};

/** A search hit as the core sends it: the menu's own entries are named by key, not repeated. */
export type SearchHit = Omit<SearchResult, "entry"> & { key: string; entry?: AddMenuEntry };

export type GraphIssue =
	| { kind: "no-root" }
	| { kind: "duplicate-id"; definition: string; id: string }
	| { kind: "dangling-edge"; definition: string; edge: string }
	| { kind: "edge-cycle"; definition: string }
	| { kind: "chain-too-long"; definition: string }
	| { kind: "group-cycle" }
	| { kind: "groups-too-deep" }
	| { kind: "too-many-group-instances" }
	| { kind: "root-instance"; definition: string }
	| { kind: "reserved-definition"; definition: string }
	| { kind: "duplicate-asset"; id: string }
	| { kind: "too-many-definitions" }
	| { kind: "too-many-nodes" };

export type LoadError =
	| { kind: "too-large"; what: string }
	| { kind: "not-a-bundle" }
	| { kind: "missing-json"; name: string }
	| { kind: "invalid-json" }
	| { kind: "invalid-schema"; issues: string[] }
	| { kind: "invalid-graph"; issues: GraphIssue[] }
	| { kind: "failed"; message: string };

export type LoadResult<T = undefined> = Result<T, LoadError>;

declare const validated: unique symbol;

/** A project the core has checked: it loads again. */
export type ValidatedProject = GraphProject & { readonly [validated]: true };

export type Zone = {
	id: string;
	kind: ZoneKind;
	inputId: string;
	outputId: string;
	parent: string | null;
	depth: number;
	members: Set<string>;
};

export type ZoneAnalysis = {
	zones: Map<string, Zone>;
	zoneOfBoundary: Map<string, string>;
	nodeZone: Map<string, string | null>;
	invalidEdges: Set<string>;
	reasons: Map<string, string>;
	unpaired: Set<string>;
};

export type Frame = {
	id: string;
	parent: string | null;
	depth: number;
	children: string[];
	descendants: Set<string>;
};

export type FrameLink = { kind: "frame" } | { kind: "invalid"; reason: string };

export type TextureLink =
	{ kind: "sample" } | { kind: "render"; id: string } | { kind: "invalid"; reason: string };

export type ResolvedNodeTypes = {
	inputTypes: Record<string, SocketType>;
	outputType: SocketType;
	resolvedInputs: NodeInputDef[];
	resolvedOutputs: NodeOutputDef[];
	bindings?: TypeBindings;
};
