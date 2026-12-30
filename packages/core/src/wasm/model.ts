import type { Core as CoreHandle } from "../../wasm/core_wasm.js";
import type { Command } from "../generated/Command";
import type { Export as ExportWire } from "../generated/Export";
import type { ExportOptions } from "../generated/ExportOptions";
import type { GroupsExport } from "../generated/GroupsExport";
import type { Incompatibility } from "../generated/Incompatibility";
import type { LayoutGraph } from "../generated/LayoutGraph";
import type { LayoutPlacement } from "../generated/LayoutPlacement";
import type { LinkAnalysisWire } from "../generated/LinkAnalysisWire";
import type { OutdatedLibraryWire } from "../generated/OutdatedLibraryWire";
import type { PathLabelWire } from "../generated/PathLabelWire";
import type { PropsSchema } from "../generated/PropsSchema";
import type { PrunableGroupWire } from "../generated/PrunableGroupWire";
import type { Target } from "../generated/Target";
import { err, ok } from "../result";
import type { Area, EditorState, GraphEditorState, Screen } from "../screen/screen";
import type {
	GroupHandleDef,
	NodeInputDef,
	NodeOutputDef,
	NodeSetting,
	NodeWidget,
	TypeVariable,
	ZoneItem,
} from "../types/descriptors";
import type { InputValue, NodeData } from "../types/node-data";
import type { SocketType } from "../types/values";
import { core } from "./init";
import { layOutGraphs, type PrintJob, printTexts } from "./modules";
import type { CopyDecl, LoopDecl, PassDecl, PlanNode, SocketRef, UniformValue } from "./plan";
import type { RenderPlan } from "./render-plan";
import { defaultScreen, defaultSettings, standardLibrary } from "./static";
import type {
	AddMenuEntry,
	Asset,
	ColorSpace,
	Frame,
	FrameLink,
	GraphDocument,
	GraphDocumentEdge,
	GraphDocumentNode,
	GraphEdge,
	GraphNode,
	GraphProject,
	HistoryCounts,
	HydratedGraphDocument,
	HydratedGraphProject,
	LoadError,
	LoadResult,
	NodeClipboard,
	PendingConnection,
	ProjectSettings,
	ResolvedNodeTypes,
	SearchHit,
	SearchResult,
	StandardLibraryEntry,
	TextureLink,
	TypeChoice,
	ValidatedProject,
	Value,
	Viewport,
	Zone,
	ZoneAnalysis,
	ZoneKind,
} from "./wire";

/** The sentinel key of the root document in `definitions`. */
export const ROOT_ID = "__root__";

/** A problem the core finds: an error breaks the project, a warning limits it. */
export type Diagnostic = {
	readonly severity: "error" | "warning";
	/** A stable kebab-case name for the kind of problem. */
	readonly code: string;
	readonly message: string;
	readonly path: readonly string[];
	readonly nodeId?: string;
	readonly edgeId?: string;
	readonly socket?: string;
	/** The renderer that can't run the problem's part, when it is one. */
	readonly renderer?: Target;
};

/** An export's file: its text, or the bytes of a binary file. */
export type GroupTextDiagnostic = {
	readonly line: number;
	readonly column: number;
	/** A kebab-case kind, or `note` for an accepted spelling. */
	readonly code: string;
	readonly message: string;
};

export type GroupTextCheck = {
	readonly errors: readonly GroupTextDiagnostic[];
	readonly notes: readonly GroupTextDiagnostic[];
};

type GroupTextReport = {
	readonly added: readonly string[];
	readonly changed: readonly string[];
	readonly removed: readonly string[];
	readonly dropped: readonly string[];
	readonly groups: readonly string[];
};

export type GroupTextApply =
	| {
			readonly ok: true;
			readonly result: unknown;
			readonly patch: ModelChange;
			readonly report: GroupTextReport;
			readonly notes: readonly GroupTextDiagnostic[];
	  }
	| {
			readonly ok: false;
			readonly errors: readonly GroupTextDiagnostic[];
			readonly notes: readonly GroupTextDiagnostic[];
	  };

/** A diagnostic of a text the Code pane shows: its UTF-16 range, and a quick fix when one names the editor's form. */
export type GroupTextSpanDiagnostic = {
	readonly from: number;
	readonly to: number;
	readonly severity: "error" | "hint";
	readonly code: string;
	readonly message: string;
	readonly fix?: { readonly from: number; readonly to: number; readonly text: string };
};

/** A UTF-16 range of a text, with the text a hover shows for it. */
export type GroupTextHover = { readonly from: number; readonly to: number; readonly text: string };

export type GroupTextCompletion = {
	readonly label: string;
	readonly kind: "node" | "group" | "socket" | "variant" | "name";
	readonly detail?: string;
};

export type ExportFile = { path: string; contents: string | Uint8Array };

export type Export = {
	files: ExportFile[];
	assets: ExportWire["assets"];
	/** The player an inline export carries; `null` for npm. */
	player: ExportWire["player"];
	/** The tracking the export carries, and the points files to write; `null` without a tracker. */
	tracking: ExportWire["tracking"];
};

/** The commands that arrange nodes. */
export type LayoutCommand = Extract<
	Command,
	{ kind: "layoutDocument" | "layoutSelection" | "layoutProject" }
>;

/** `command` with the placements in its options. */
function withPlacements(command: LayoutCommand, placements: LayoutPlacement[]): LayoutCommand {
	const options = { ...command.args?.options, placements };
	if (command.kind === "layoutDocument") {
		return { kind: command.kind, args: { ...command.args, options } };
	}
	return { kind: command.kind, args: { options } };
}

/** The editor's state for a model, mirrored from the WASM core. */
export type GraphModelState = {
	project: HydratedGraphProject;
	settings: ProjectSettings;
	assets: Asset[];
	screen: Screen;
	activeArea: string | null;
	selectedNodeIds: string[];
	path: string[];
};

type DocumentMeta = Pick<
	HydratedGraphDocument,
	"label" | "locked" | "viewport" | "typeVariables" | "inputs" | "outputs" | "defaults"
>;

/** A document's metadata as the patch sends it: absent values are null. */
type DocumentMetaWire = {
	label: string | null;
	locked: boolean;
	viewport: Viewport | null;
	typeVariables: TypeVariable[];
	inputs: GroupHandleDef[];
	outputs: GroupHandleDef[];
	defaults: Record<string, InputValue>;
};

/** A document's changes since the last patch, as `DocumentPatch` sends them. */
type DocumentChange = {
	nodes: GraphDocumentNode[];
	removedNodeIds: string[];
	edges: GraphDocumentEdge[];
	removedEdgeIds: string[];
	revision: number;
	/** Present when the metadata changed. */
	meta?: DocumentMetaWire;
};

/** What a command changed, as `ModelPatch` sends it. Absent parts didn't change. */
type ModelChange = {
	documents: Record<string, DocumentChange>;
	added: Record<string, GraphDocument>;
	/** Library documents the project now holds, by key: the front end's own copies. */
	addedLibrary: string[];
	removed: string[];
	settings?: ProjectSettings;
	assets?: Asset[];
	screen?: Screen;
	selection?: string[];
	path?: string[];
	activeArea?: string | null;
	history?: HistoryCounts;
	/** The core's structure revision, present when it moved on. */
	structure?: number;
	/** The core's content revision, present when it moved on. */
	content?: number;
	/** The core's analysis revision, present when it moved on. */
	analysis?: number;
};

/** A node's types at a path: its resolved sockets, and the type of each handle. */
export type NodeSockets = {
	inputs: NodeInputDef[];
	outputs: NodeOutputDef[];
	inputTypes: Record<string, SocketType>;
	outputTypes: Record<string, SocketType>;
};

/** What the core's `linkAnalysis` answers added up for a document, with the version the core knows it by. */
type LinkAnalysisHeld = {
	version: number;
	/** The analysis revision it holds at. */
	revision: number;
	pass: Record<string, TextureLink | null>;
	outputs: Record<string, Record<string, boolean>>;
	frame: Record<string, FrameLink | null>;
};

/** Texture links and render targets of the document at a path. */
type PassAnalysisView = {
	link(path: readonly string[], edge: GraphEdge): TextureLink | undefined;
	renders(): ReadonlyMap<string, SocketRef>;
};

/** Which frame values the document at a path has, and how its links carry them. */
type FrameValueView = {
	isFrameValue(path: readonly string[], node: string, handle: string): boolean;
	link(path: readonly string[], edge: GraphEdge): FrameLink | undefined;
};

/**
 * Shader options: the definitions whose unlinked inputs are uniforms, whether
 * only the root's interface (its group inputs) is among them (`interfaceOnly`,
 * as an export plans it), whether each program also carries its GLSL ES 3.00
 * translation, whether literal-only
 * nodes are evaluated while generating (`noFolding` turns that off), and
 * whether values are read from the frame program rather than computed in the
 * shader (`noHoisting` computes them in the shader).
 */
export type ShaderOptions = {
	uniformScopes?: readonly string[];
	interfaceOnly?: boolean;
	glsl?: boolean;
	noFolding?: boolean;
	noHoisting?: boolean;
};

/** The frame inputs the Time, Delta and Frame nodes read on the CPU. */
export type CpuClock = { time: number; delta: number; frame: number };

const NO_CPU_CLOCK: CpuClock = { time: 0, delta: 0, frame: 0 };

export type VariableChoice = {
	variable: TypeVariable;
	type: SocketType;
	inferred: SocketType;
	forced: SocketType | undefined;
	inferable: boolean;
};

/** What a node's descriptor says about its settings, defaults and widget. */
export type NodeDescriptorView = {
	settings: (NodeSetting & { options: { value: string; label: string }[] })[];
	defaultData: NodeData;
	widget: NodeWidget | null;
};

/** The output node stays: it can't be deleted. */
const NON_DELETABLE_TYPES: ReadonlySet<string> = new Set(["frag-output"]);

export class ModelHistory {
	constructor(private readonly counts: HistoryCounts) {}

	get canUndo(): boolean {
		return this.counts.undo > 0;
	}

	get canRedo(): boolean {
		return this.counts.redo > 0;
	}

	/** The number of undo and redo steps, as a copy. */
	get depths(): HistoryCounts {
		return { undo: this.counts.undo, redo: this.counts.redo };
	}
}

/** A render plan's JSON as the core writes it, and its frame program's. */
export type RenderPlanText = { plan: string; frame: string };

type Memo = { version: string; value: unknown };

/** Whether the library groups' types are being worked out, or were. */
let libraryTypesWarmed = false;

/**
 * `$core`'s `GraphModel` over the Rust core. Edits go through `apply`, which
 * returns the command's result and a patch the model mirrors into
 * `state.project` (plain documents, or the editor's reactive ones through
 * `createDocument`). Reads the mirror can't answer are queries to the core,
 * cached until a patch they could depend on arrives.
 */
export class GraphModel {
	protected readonly state: GraphModelState;
	readonly history: ModelHistory;
	private readonly counts: HistoryCounts;
	private readonly handle: CoreHandle;
	private disposed = false;
	private releasePending = false;
	/** The passes of the last plan `renderPlan` gave out, by the serial the core names them with. */
	private heldPasses = new Map<number, PassDecl>();

	/**
	 * Bumped by a patch that changed anything but nodes' positions, input
	 * values and curves: what types, zones and links derive from. Memos are
	 * keyed on it, so a front end that reads them reactively sees it change.
	 */
	private readonly structure = this.createVersion();
	/** Bumped by a patch that changed anything but nodes' positions. */
	private readonly content = this.createVersion();
	/**
	 * Bumped by a patch that changed what the pass, frame value and hidden input analyses
	 * answer: the structure's changes, and a value one of them reads (a group's enum, a Color
	 * Ramp's space, an Index Switch's index, a size), not a plain number, vector or colour.
	 */
	private readonly analysis = this.createVersion();
	private readonly memos = new Map<string, Memo>();
	/** The link analyses of each document, by path, kept up with the changes the core sends. */
	private readonly linkHeld = new Map<string, LinkAnalysisHeld>();
	private recentLinks: { path: readonly string[]; held: LinkAnalysisHeld } | undefined;
	/**
	 * The standard library documents the project holds that no one has read yet: they stay out of
	 * `project.definitions` until `definition` copies one in.
	 */
	private dormant = new Set<string>();

	/** `sequentialIds` gives ids `id1`, `id2`, ... (tests and scenarios); otherwise random UUIDs. */
	constructor(
		project: GraphProject = emptyProject(),
		{ sequentialIds = false }: { sequentialIds?: boolean } = {},
	) {
		this.state = this.createState();
		this.counts = this.createHistoryCounts();
		this.history = new ModelHistory(this.counts);
		this.handle = new (core().Core)(JSON.stringify(project), sequentialIds);
		this.loadMirror();
	}

	// ── Hooks for front ends ────────────────────────────────────────────────

	/** The cell a revision is kept in. A front end makes it reactive. */
	protected createVersion(): { value: number } {
		return { value: 0 };
	}

	protected createState(): GraphModelState {
		return {
			project: { definitions: new Map() },
			settings: defaultSettings(),
			assets: [],
			screen: defaultScreen(),
			activeArea: null,
			selectedNodeIds: [],
			path: [],
		};
	}

	/** A document holding `content`'s fields. Its arrays and maps are shared, so a front end must replace them, never change them. */
	protected createDocument(content?: HydratedGraphDocument): HydratedGraphDocument {
		return createPlainDocument(content);
	}

	protected createHistoryCounts(): HistoryCounts {
		return { undo: 0, redo: 0 };
	}

	// ── Mirror: loading and patches ─────────────────────────────────────────

	private loadMirror() {
		const saved = JSON.parse(this.handle.projectJson()) as GraphProject;
		const definitions = new Map<string, HydratedGraphDocument>();
		const own = JSON.parse(this.handle.definitionsJson()) as Record<string, GraphDocument>;
		const before = this.state.project.definitions;
		for (const [key, doc] of Object.entries(own)) {
			definitions.set(key, this.hydrate(doc, this.createDocument(), before.get(key)));
		}
		this.dormant = new Set(JSON.parse(this.handle.libraryKeys()) as string[]);
		this.state.project = { definitions };
		if (saved.settings) this.state.settings = saved.settings;
		if (saved.layout) this.state.screen = saved.layout;
		this.state.assets = saved.assets ?? [];
		this.state.activeArea = this.read<string | null>("activeArea");
		this.counts.undo = 0;
		this.counts.redo = 0;
	}

	/**
	 * The project's document under `key`, or undefined. A standard library document is copied in
	 * on its first read, so the documents nobody reads cost nothing to start a model with. The
	 * project holds only the library documents it uses; any other is the library's own.
	 */
	definition(key: string): HydratedGraphDocument | undefined {
		const doc = this.state.project.definitions.get(key);
		if (doc || !(this.dormant.has(key) || isLibraryDocument(key))) return doc;
		const copy = this.createDocument(sharedLibraryDocument(key));
		this.dormant.delete(key);
		this.state.project.definitions.set(key, copy);
		return copy;
	}

	private hydrate(
		doc: GraphDocument,
		target: HydratedGraphDocument = this.createDocument(),
		before?: HydratedGraphDocument,
	) {
		return hydrateInto(target, doc, before);
	}

	/**
	 * Writes a patch into the mirror. Arrays and maps are reassigned, never
	 * mutated, so a front end's reactive storage sees each change.
	 */
	private applyPatch(change: ModelChange) {
		const gone = new Set<string>(change.removed);
		if (
			change.removed.length > 0 ||
			Object.keys(change.added).length > 0 ||
			change.addedLibrary.length > 0
		) {
			const next = new Map(this.state.project.definitions);
			for (const key of change.removed) {
				next.delete(key);
				this.dormant.delete(key);
			}
			for (const [key, doc] of Object.entries(change.added)) {
				this.dormant.delete(key);
				next.set(key, this.hydrate(doc, this.createDocument()));
			}
			for (const key of change.addedLibrary) {
				next.delete(key);
				this.dormant.add(key);
			}
			this.state.project = { definitions: next };
		}
		for (const [key, part] of Object.entries(change.documents)) {
			// A library document the project changes is copied in first, from the library's own text.
			const doc = this.definition(key);
			if (!doc) throw new Error(`a patch changed "${key}", which the mirror doesn't hold`);
			mergeDocument(doc, part);
			if (part.meta) Object.assign(doc, metaFromWire(part.meta));
			for (const id of part.removedNodeIds) gone.add(id);
		}
		if (gone.size > 0) this.forgetMemos(gone);
		if (change.settings) this.state.settings = change.settings;
		if (change.assets) this.state.assets = change.assets;
		if (change.screen) this.state.screen = change.screen;
		// Kept while the ids are, so nothing reading it runs again.
		if (change.path && !sameItems(change.path, this.state.path)) this.state.path = change.path;
		if (change.activeArea !== undefined) this.state.activeArea = change.activeArea;
		if (change.selection) this.mirrorSelection(change.selection);
		if (change.history) {
			this.counts.undo = change.history.undo;
			this.counts.redo = change.history.redo;
		}
		if (change.structure !== undefined) this.structure.value++;
		if (change.content !== undefined) this.content.value++;
		if (change.analysis !== undefined) this.analysis.value++;
	}

	/** The document in view keeps the selection as its nodes' flags. */
	private mirrorSelection(selection: string[]) {
		this.state.selectedNodeIds = selection;
		const doc = this.documentAt(this.state.path);
		const ids = new Set(selection);
		const changed: GraphNode[] = [];
		const nodes = doc.nodes.map((node) => {
			if ((node.selected ?? false) === ids.has(node.id)) return node;
			const flagged = { ...node, selected: ids.has(node.id) };
			changed.push(flagged);
			return flagged;
		});
		if (changed.length === 0) return;
		doc.nodes = nodes;
		const byId = new Map(doc.nodesById);
		for (const node of changed) byId.set(node.id, node);
		doc.nodesById = byId;
	}

	// ── Commands ────────────────────────────────────────────────────────────

	/**
	 * Runs an edit given as data: returns what the command returned, with the
	 * mirror already brought up to date.
	 */
	apply(command: Command): unknown {
		return this.send(command);
	}

	/** `apply`, or the reason the model refused the command: `undefined` when it took it. */
	tryApply(command: Command): string | undefined {
		try {
			this.apply(command);
			return undefined;
		} catch (error) {
			if (error instanceof Error) return error.message;
			throw error;
		}
	}

	/**
	 * A layout command, run. The core here has no layout engine: it gives the graphs the layout
	 * sends to ELK, which a module of its own lays out, and the command is applied with the
	 * placements, as one edit.
	 *
	 * What the command means is fixed when it is asked: the open document, and for a selection the
	 * nodes selected then, whatever is open or selected by the time the module answers. The
	 * placements are of the project as it was asked, so if its content changed meanwhile (the nodes
	 * and links, not their positions) they are asked for again.
	 */
	async layout(command: LayoutCommand): Promise<boolean> {
		const asked = this.layoutAsked(command);
		if (!asked) return false;
		for (;;) {
			const content = this.content.value;
			const graphs = this.read<LayoutGraph[]>("layoutGraphs", { command: asked });
			if (graphs.length === 0) return this.apply(asked) === true;
			const placements = await layOutGraphs(graphs);
			if (this.content.value !== content) continue;
			return this.apply(withPlacements(asked, placements)) === true;
		}
	}

	/** `command` with the document and the nodes it means named, or `null` when it lays out nothing. */
	private layoutAsked(command: LayoutCommand): LayoutCommand | null {
		switch (command.kind) {
			case "layoutProject":
				return command;
			case "layoutDocument":
				return {
					kind: "layoutDocument",
					args: {
						...command.args,
						definitionRef: command.args?.definitionRef ?? this.activeDefinitionRef,
					},
				};
			case "layoutSelection": {
				if (this.isLocked || this.state.selectedNodeIds.length === 0) return null;
				return {
					kind: "layoutDocument",
					args: {
						definitionRef: this.activeDefinitionRef,
						options: {
							...command.args?.options,
							nodeIds: [...this.state.selectedNodeIds],
						},
					},
				};
			}
		}
	}

	/**
	 * `apply`, also returning the patch as the core wrote it (`{ result, patch }`,
	 * the wire form of `Applied`). A dry-run batch's patch describes a change the
	 * core took back, so the mirror isn't brought up to date with it.
	 */
	applied(command: Command): { result: unknown; patch: unknown } {
		const { result, patch } = JSON.parse(this.handle.apply(JSON.stringify(command))) as {
			result: unknown;
			patch: ModelChange;
		};
		if (!(command.kind === "batch" && command.args.dryRun === true)) this.applyPatch(patch);
		return { result, patch };
	}

	private send(command: Command): unknown {
		return this.applied(command).result;
	}

	/**
	 * A query as the core's `{ kind, args }` JSON, answered parsed. For a query
	 * that arrives as data, such as the live bridge's; the caller names what it
	 * expects of the answer.
	 */
	query(query: { kind: string; args?: unknown }): unknown {
		return JSON.parse(this.handle.query(JSON.stringify(query))) as unknown;
	}

	/** The camera of a document. Not an undo step: the camera isn't content. */
	setViewport(definitionRef: string, viewport: Viewport | undefined) {
		this.send({
			kind: "setViewport",
			args: { key: definitionRef, viewport: viewport ?? null },
		});
	}

	/**
	 * Replaces the project with saved JSON, which the core parses once. The project stays as it
	 * was when the JSON doesn't load, with the error `parseProject` gives. Returns the saved
	 * project's JSON value, which the caller can read without parsing the text again.
	 */
	replaceProject(text: string): LoadResult<GraphProject> {
		const json = readJson(text);
		if (!json.ok) return json;
		const result = this.send({ kind: "loadFromString", args: { text } }) as
			{ ok: true } | { ok: false; error: LoadError };
		if (!result.ok) {
			// The core refused what `parseProject` would refuse too: its message is the one to show.
			const checked = this.parseProject(text);
			return checked.ok ? err(result.error) : checked;
		}
		this.loadMirror();
		this.memos.clear();
		this.linkHeld.clear();
		this.recentLinks = undefined;
		this.structure.value++;
		this.content.value++;
		this.analysis.value++;
		return ok(json.value);
	}

	undo() {
		this.apply({ kind: "undo" });
	}

	redo() {
		this.apply({ kind: "redo" });
	}

	markSaved() {
		this.apply({ kind: "markSaved" });
	}

	enterGroup(groupNodeId: string) {
		this.apply({ kind: "enterGroup", args: { groupNodeId } });
	}

	exitGroup() {
		this.apply({ kind: "exitGroup" });
	}

	jumpToPath(path: string[]) {
		this.apply({ kind: "jumpToPath", args: { path } });
	}

	/** Makes a graph area the one commands act on; `null` leaves it to the first graph area. */
	setActiveArea(areaId: string | null) {
		this.apply({ kind: "setActiveArea", args: { id: areaId } });
	}

	setScreen(screen: Screen) {
		this.apply({ kind: "setScreen", args: { screen } });
	}

	updateSettings(settings: ProjectSettings): boolean {
		return this.send({ kind: "updateSettings", args: { settings } }) as boolean;
	}

	setAreaEditor(id: string, editor: EditorState) {
		this.apply({ kind: "setAreaEditor", args: { id, editor } });
	}

	setAreaPath(id: string, path: string[]) {
		this.apply({ kind: "setAreaPath", args: { id, path } });
	}

	// ── Project and files ───────────────────────────────────────────────────

	get project(): HydratedGraphProject {
		return this.state.project;
	}

	get settings(): ProjectSettings {
		return this.state.settings;
	}

	get screen(): Screen {
		return this.state.screen;
	}

	get assets(): readonly Asset[] {
		return this.state.assets;
	}

	asset(id: string): Asset | undefined {
		return this.state.assets.find((asset) => asset.id === id);
	}

	assetByHash(hash: string): Asset | undefined {
		return this.state.assets.find((asset) => asset.hash === hash);
	}

	assetUsages(): ReadonlyMap<string, number> {
		return this.memo(
			"assetUsages",
			() => new Map(Object.entries(this.read<Record<string, number>>("assetUsages"))),
			this.structure.value,
		);
	}

	/**
	 * Every problem the core finds in the project, as the `diagnostics` query
	 * lists them. `hasFile` says which assets' files are at hand.
	 */
	diagnostics(hasFile: (assetId: string) => boolean = () => false): readonly Diagnostic[] {
		const withFile = this.state.assets.filter((asset) => hasFile(asset.id)).map((a) => a.id);
		return this.read<Diagnostic[]>("diagnostics", { withFile });
	}

	missingAsset(nodeId: string, hasFile: (assetId: string) => boolean): boolean {
		const withFile = this.state.assets.filter((asset) => hasFile(asset.id)).map((a) => a.id);
		return this.read<boolean>("missingAsset", { id: nodeId, withFile });
	}

	outdatedLibraryVersion(nodeId: string): OutdatedLibraryWire | undefined {
		return (
			this.read<OutdatedLibraryWire | null>("outdatedLibraryVersion", {
				nodeId,
			}) ?? undefined
		);
	}

	/** The standard library's entries, in menu order. */
	get library(): readonly StandardLibraryEntry[] {
		return standardLibrary;
	}

	hasUnsavedChanges(): boolean {
		return this.read<boolean>("hasUnsavedChanges");
	}

	/** The undo and redo steps available, as a copy. */
	get historyCounts(): HistoryCounts {
		return this.history.depths;
	}

	/**
	 * Frees the core's copy of the project; the model can't be used afterwards. The
	 * garbage collector frees it too, but only when it runs, and a run of many
	 * models can exhaust the WebAssembly memory before then.
	 */
	dispose() {
		this.disposed = true;
		this.handle.free();
	}

	/**
	 * Drops the plan the core let go of last. Called when the caller is idle: `renderPlan`
	 * schedules it once the answer is given.
	 */
	releaseRetiredPlan(): void {
		this.handle.releaseRetiredPlan();
	}

	getProjectJson(): string {
		return this.handle.projectJson();
	}

	/** The content revision: it moves on with any change to what the project holds. */
	get contentRevision(): number {
		return this.content.value;
	}

	/** The analysis revision: what `passAnalysis`, `frameValueAnalysis` and `hiddenInputs` answer holds while it does. */
	get analysisRevision(): number {
		return this.analysis.value;
	}

	/** Checks a saved project's text as the core loads it; nothing is changed. */
	parseProject(text: string): LoadResult<GraphProject> {
		const json = readJson(text);
		if (!json.ok) return json;
		try {
			new (core().Core)(text, true).free();
		} catch (error) {
			return err({
				kind: "invalid-schema",
				issues: [error instanceof Error ? error.message : String(error)],
			});
		}
		return ok(json.value as ValidatedProject);
	}

	getPrunableGroups(): PrunableGroupWire[] {
		return this.memo(
			"getPrunableGroups",
			() => this.read<PrunableGroupWire[]>("getPrunableGroups"),
			this.content.value,
		);
	}

	/** Whether an Audio In of the project is set to the microphone, linked or not. */
	usesMicrophone(): boolean {
		return this.memo("usesMicrophone", () => this.handle.usesMicrophone(), this.content.value);
	}

	// ── Areas and navigation ────────────────────────────────────────────────

	get activeArea(): string | null {
		return this.state.activeArea;
	}

	get path(): string[] {
		return this.state.path;
	}

	set path(value: string[]) {
		this.jumpToPath(value);
	}

	get selectedNodeIds(): string[] {
		return this.state.selectedNodeIds;
	}

	set selectedNodeIds(value: string[]) {
		this.apply({ kind: "selectNodes", args: { nodeIds: value } });
	}

	get selectedGroupRef(): string | undefined {
		for (const id of this.state.selectedNodeIds) {
			const node = this.activeDocument.nodesById.get(id);
			if (node?.type === "node-group" && node.group) return node.group.definitionRef;
		}
		return undefined;
	}

	graphAreas(): (Area & { editor: GraphEditorState })[] {
		return this.state.screen.areas.filter(
			(area): area is Area & { editor: GraphEditorState } => area.editor.type === "graph",
		);
	}

	graphArea(id: string): (Area & { editor: GraphEditorState }) | undefined {
		return this.graphAreas().find((area) => area.id === id);
	}

	get root(): HydratedGraphDocument {
		const root = this.state.project.definitions.get(ROOT_ID);
		if (!root) throw new Error("the project has no root document");
		return root;
	}

	/** The document at a path of group nodes; the root when the path doesn't lead to one. */
	documentAt(path: readonly string[]): HydratedGraphDocument {
		return this.definition(this.definitionRefAt(path)) ?? this.root;
	}

	definitionRefAt(path: readonly string[]): string {
		let ref = ROOT_ID;
		for (const id of path) {
			const node = this.definition(ref)?.nodesById.get(id);
			if (node?.type !== "node-group" || !node.group) return ROOT_ID;
			ref = node.group.definitionRef;
		}
		return ref;
	}

	get activeDocument(): HydratedGraphDocument {
		return this.documentAt(this.state.path);
	}

	get activeDefinitionRef(): string {
		return this.definitionRefAt(this.state.path);
	}

	get isLocked(): boolean {
		return this.isLockedAt(this.state.path);
	}

	isLockedAt(path: readonly string[]): boolean {
		return this.memo(
			`locked:${keyOf(path)}`,
			() => this.read<boolean>("isLockedAt", { path }),
			this.structure.value,
		);
	}

	get pathLabels(): PathLabelWire[] {
		return this.pathLabelsAt(this.state.path);
	}

	pathLabelsAt(path: readonly string[]): PathLabelWire[] {
		return this.memo(
			`labels:${keyOf(path)}`,
			() => this.read<PathLabelWire[]>("pathLabels", { path }),
			this.structure.value,
		);
	}

	// ── Nodes ───────────────────────────────────────────────────────────────

	/** The node with this id, in whichever document holds it (the active one first). */
	resolveNode(nodeId: string): GraphNode | undefined {
		return this.documentOf(nodeId)?.nodesById.get(nodeId);
	}

	definitionRefOf(nodeId: string): string | undefined {
		return this.resolveNode(nodeId)?.group?.definitionRef;
	}

	private documentOf(nodeId: string): HydratedGraphDocument | undefined {
		const active = this.activeDocument;
		if (active.nodesById.has(nodeId)) return active;
		for (const doc of this.state.project.definitions.values()) {
			if (doc.nodesById.has(nodeId)) return doc;
		}
		// The library documents nobody has read yet are searched last, copying each in.
		for (const key of [...this.dormant]) {
			const doc = this.definition(key);
			if (doc?.nodesById.has(nodeId)) return doc;
		}
		return undefined;
	}

	/**
	 * Every node of the document at `path` with its resolved sockets and handle
	 * types, in one query. Resolving one node reads its links' sources, and a
	 * group's sockets read its definition, so the answer is kept until any
	 * change to the project's structure.
	 */
	nodeSockets(path: readonly string[] = this.state.path): Record<string, NodeSockets> {
		return this.memo(
			`sockets:${keyOf(path)}`,
			() => this.read<Record<string, NodeSockets>>("nodeSockets", { path }),
			this.structure.value,
		);
	}

	resolveNodeInputs(nodeId: string, path: readonly string[] = this.state.path): NodeInputDef[] {
		const sockets = this.nodeSockets(path)[nodeId];
		if (sockets) return sockets.inputs;
		return this.memo(
			`inputs:${keyOf(path)}:${nodeId}`,
			() => this.read<NodeInputDef[]>("resolveNodeInputs", { nodeId, path }),
			this.structure.value,
		);
	}

	resolveNodeOutputs(nodeId: string, path: readonly string[] = this.state.path): NodeOutputDef[] {
		const sockets = this.nodeSockets(path)[nodeId];
		if (sockets) return sockets.outputs;
		return this.memo(
			`outputs:${keyOf(path)}:${nodeId}`,
			() => this.read<NodeOutputDef[]>("resolveNodeOutputs", { nodeId, path }),
			this.structure.value,
		);
	}

	resolveInputType(
		nodeId: string,
		inputId: string,
		path: readonly string[] = this.state.path,
	): SocketType {
		const known = this.nodeSockets(path)[nodeId]?.inputTypes[inputId];
		if (known) return known;
		return this.memo(
			`intype:${keyOf(path)}:${nodeId}:${inputId}`,
			() => this.read<SocketType>("resolveInputType", { nodeId, inputId, path }),
			this.structure.value,
		);
	}

	resolveOutputHandleType(
		nodeId: string,
		handleId: string,
		path: readonly string[] = this.state.path,
	): SocketType {
		const known = this.nodeSockets(path)[nodeId]?.outputTypes[handleId];
		if (known) return known;
		return this.memo(
			`outtype:${keyOf(path)}:${nodeId}:${handleId}`,
			() => this.read<SocketType>("resolveOutputHandleType", { nodeId, handleId, path }),
			this.structure.value,
		);
	}

	/** The resolved types of every node of the document at `path`, as `typesAt` gives them. */
	typesAt(path: readonly string[] = this.state.path): Map<string, ResolvedNodeTypes> {
		return this.memo(
			`types:${keyOf(path)}`,
			() =>
				new Map(
					Object.entries(
						this.read<Record<string, ResolvedNodeTypes>>("typesAt", { path }),
					),
				),
			this.structure.value,
		);
	}

	/** The nodes among `nodeIds` and the links between them, copied from the active document. */
	copyNodes(nodeIds: Iterable<string>): NodeClipboard | undefined {
		return this.read<NodeClipboard | null>("copyNodes", { nodeIds: [...nodeIds] }) ?? undefined;
	}

	/** The JSON of a group bundle, with the user groups it nests; see `$core`'s `exportGroups`. */
	exportGroups(definitionRef: string): GroupsExport {
		const exported = this.read<GroupsExport | null>("exportGroups", { definitionRef });
		if (!exported) throw new Error(`the project has no group "${definitionRef}"`);
		return exported;
	}

	/**
	 * The value a node's output takes at a pixel on the CPU, for the root
	 * document, as `$core`'s testing `evaluate` gives it.
	 */
	cpuEvaluate(
		nodeId: string,
		handleId: string,
		colorSpace: ColorSpace = "srgb",
		resolution: readonly [number, number] = [1, 1],
		uv: readonly [number, number] = [0.5, 0.5],
		clock: CpuClock = NO_CPU_CLOCK,
	): Value {
		return this.read<Value>("cpuEvaluate", {
			nodeId,
			handleId,
			colorSpace,
			resolution,
			uv,
			clock,
		});
	}

	/**
	 * The canvas colour (RGBA, four numbers per pixel, in order) of a node's
	 * output at each UV in `uvs` (flat pairs, origin bottom-left): as
	 * `cpuEvaluate` at each, but building the textures the pixels share once.
	 */
	cpuEvaluatePixels(
		nodeId: string,
		handleId: string,
		options: { colorSpace: ColorSpace; resolution: readonly [number, number]; clock: CpuClock },
		uvs: Float64Array,
	): Float64Array {
		return this.handle.cpuEvaluatePixels(nodeId, handleId, JSON.stringify(options), uvs);
	}

	/**
	 * The inputs of a node hidden at `path`. Every node of the document at `path`
	 * is answered by one query, so a node's lookup is a read of the memo.
	 */
	hiddenInputs(nodeId: string, path: readonly string[] = this.state.path): Set<string> {
		const hidden = this.memo(
			`hidden:${keyOf(path)}`,
			() => this.read<Partial<Record<string, string[]>>>("hiddenInputs", { path }),
			this.analysis.value,
		);
		return new Set(hidden[nodeId]);
	}

	typeChoice(nodeId: string, path: readonly string[] = this.state.path): TypeChoice | undefined {
		return this.memo(
			`choices:${keyOf(path)}`,
			() => this.read<Partial<Record<string, TypeChoice>>>("typeChoices", { path }),
			this.structure.value,
		)[nodeId];
	}

	variableChoices(nodeId: string, path: readonly string[] = this.state.path): VariableChoice[] {
		return (
			this.memo(
				`variables:${keyOf(path)}`,
				() =>
					this.read<Partial<Record<string, VariableChoice[]>>>("variableChoices", {
						path,
					}),
				this.structure.value,
			)[nodeId] ?? []
		);
	}

	/** A node's label, read from the labels of the document holding it. */
	nodeLabel(nodeId: string): string {
		const doc = this.documentOf(nodeId);
		if (!doc) return "";
		const definition = this.keyOfDocument(doc);
		return (
			this.memo(
				`labels:${definition}`,
				() =>
					this.read<Partial<Record<string, string>>>("nodeLabels", {
						document: { definition },
					}),
				this.structure.value,
			)[nodeId] ?? ""
		);
	}

	defaultNodeLabel(nodeId: string): string {
		return this.memo(
			`defaultLabel:${nodeId}`,
			() => this.read<string>("defaultNodeLabel", { nodeId }),
			this.structure.value,
		);
	}

	isLabelAvailable(label: string, excludeDefinitionRef?: string): boolean {
		return this.read<boolean>("isLabelAvailable", { label, excludeDefinitionRef });
	}

	/** Whether a link may be made, as `isValidConnection` decides for a link drag. */
	isValidConnection(connection: {
		source?: string | null;
		sourceHandle?: string | null;
		target?: string | null;
		targetHandle?: string | null;
	}): boolean {
		if (!connection.source || !connection.target) return false;
		return this.read<boolean>("isValidConnection", {
			connection: {
				source: connection.source,
				sourceHandle: connection.sourceHandle ?? "",
				target: connection.target,
				targetHandle: connection.targetHandle ?? "",
			},
		});
	}

	/**
	 * Works out the library groups' types when the browser is idle, a group at a time, so the
	 * first link menu opens without doing it. Once for the page: what it finds is kept for every model.
	 */
	warmLibraryTypes(): void {
		if (libraryTypesWarmed) return;
		libraryTypesWarmed = true;
		const idle = (
			globalThis as {
				requestIdleCallback?: (
					callback: (deadline: { timeRemaining(): number }) => void,
					options: { timeout: number },
				) => number;
			}
		).requestIdleCallback;
		if (!idle) return;
		let next = 0;
		const slice = (deadline: { timeRemaining(): number }) => {
			try {
				for (;;) {
					const reached = this.read<number>("warmLibraryTypes", { from: next, count: 1 });
					if (reached === next) return;
					next = reached;
					if (deadline.timeRemaining() <= 2) break;
				}
			} catch {
				// A model that was disposed has nothing to work out any more.
				return;
			}
			idle(slice, { timeout: 10_000 });
		};
		idle(slice, { timeout: 10_000 });
	}

	entryHandleFor(entry: AddMenuEntry, pending: PendingConnection): string | undefined {
		return this.read<string | null>("entryHandleFor", { key: entry.key, pending }) ?? undefined;
	}

	/** The menu's entries; with a pending connection, only those a link from it can connect to. */
	connectableEntries(
		pending: PendingConnection | undefined,
		options: { developerTools?: boolean } = {},
	): AddMenuEntry[] {
		return JSON.parse(
			this.handle.connectableMenu(
				JSON.stringify(pending ?? null),
				options.developerTools ?? false,
			),
		) as AddMenuEntry[];
	}

	addMenuEntries(options: { developerTools?: boolean } = {}): AddMenuEntry[] {
		const developerTools = options.developerTools ?? false;
		return this.memo(
			`addMenu:${String(developerTools)}`,
			() => JSON.parse(this.handle.addMenuEntries(developerTools)) as AddMenuEntry[],
			this.structure.value,
		);
	}

	/**
	 * The menu entries a query finds, best first. With a pending connection only
	 * those a link from it can connect to are searched.
	 */
	searchEntries(
		query: string,
		options: { pending?: PendingConnection; developerTools?: boolean } = {},
	): SearchResult[] {
		const developerTools = options.developerTools ?? false;
		const hits = JSON.parse(
			this.handle.searchMenu(query, JSON.stringify(options.pending ?? null), developerTools),
		) as SearchHit[];
		if (hits.length === 0) return [];
		const menu = new Map(this.addMenuEntries({ developerTools }).map((e) => [e.key, e]));
		return hits.map(({ key, entry, ...rest }) => {
			const found = entry ?? menu.get(key);
			if (!found) throw new Error(`the search found "${key}", which isn't in the menu`);
			return { ...rest, entry: found };
		});
	}

	/** A node's settings, default data and widget, as its descriptor gives them in this project. */
	resolveDescriptor(node: GraphNode): NodeDescriptorView {
		return JSON.parse(this.handle.nodeDescriptor(JSON.stringify(node))) as NodeDescriptorView;
	}

	getZoneItems(zoneId: string): ZoneItem[] {
		return this.memo(
			`zoneItems:${zoneId}`,
			() => this.read<ZoneItem[]>("getZoneItems", { zoneId }),
			this.structure.value,
		);
	}

	zoneKind(zoneId: string): ZoneKind | undefined {
		return this.read<ZoneKind | null>("zoneKind", { zoneId }) ?? undefined;
	}

	getRenderItems(nodeId: string): ZoneItem[] {
		return this.memo(
			`renderItems:${nodeId}`,
			() => this.read<ZoneItem[]>("getRenderItems", { nodeId }),
			this.content.value,
		);
	}

	// ── Analyses ────────────────────────────────────────────────────────────

	/**
	 * A document's zones and invalid links. Keyed on the project's structure:
	 * zone rules read the groups that nest a zone, not only the document.
	 */
	zoneAnalysis(doc: HydratedGraphDocument): ZoneAnalysis {
		const key = this.keyOfDocument(doc);
		return this.memo(
			`zones:${key}`,
			() => {
				const wire = this.read<{
					zones: Record<string, Zone & { members: string[] }>;
					zoneOfBoundary: Record<string, string>;
					invalidEdges: string[];
					reasons: Record<string, string>;
					unpaired: string[];
				}>("zoneAnalysis", { document: { definition: key } });
				return {
					zones: new Map(
						Object.entries(wire.zones).map(([id, zone]) => [
							id,
							{ ...zone, members: new Set(zone.members) },
						]),
					),
					zoneOfBoundary: new Map(Object.entries(wire.zoneOfBoundary)),
					invalidEdges: new Set(wire.invalidEdges),
					reasons: new Map(Object.entries(wire.reasons)),
					unpaired: new Set(wire.unpaired),
				};
			},
			this.structure.value,
		);
	}

	get activeZones(): ZoneAnalysis {
		return this.zoneAnalysis(this.activeDocument);
	}

	isEdgeInvalid(edgeId: string): boolean {
		return this.activeZones.invalidEdges.has(edgeId);
	}

	zoneLinkReason(edgeId: string): string | undefined {
		return this.activeZones.reasons.get(edgeId);
	}

	/** A document's frames. Membership reads only node ids, types and each node's `frame`, never positions. */
	frameAnalysis(doc: HydratedGraphDocument): {
		frames: Map<string, Frame>;
		frameOf: Map<string, string>;
	} {
		const key = this.keyOfDocument(doc);
		return this.memo(
			`frames:${key}`,
			() => {
				const wire = this.read<{
					frames: Record<string, Omit<Frame, "descendants"> & { descendants: string[] }>;
					frameOf: Record<string, string>;
				}>("frameAnalysis", { document: { definition: key } });
				return {
					frames: new Map(
						Object.entries(wire.frames).map(([id, frame]) => [
							id,
							{ ...frame, descendants: new Set(frame.descendants) },
						]),
					),
					frameOf: new Map(Object.entries(wire.frameOf)),
				};
			},
			this.structure.value,
		);
	}

	/** Links whose socket an instance of a group doesn't have. */
	unavailableLinks(
		doc: HydratedGraphDocument,
		path: readonly string[] = this.state.path,
	): Set<string> {
		if (this.documentAt(path) !== doc)
			throw new Error("the document isn't the one at that path");
		return new Set(
			this.memo(
				`unavailable:${keyOf(path)}`,
				() => this.read<string[]>("unavailableLinks", { path }),
				this.structure.value,
			),
		);
	}

	passAnalysis(): PassAnalysisView {
		return {
			link: (path, edge) => this.passLinks(path)[edge.id] ?? undefined,
			renders: () => new Map(Object.entries(this.passRenders())),
		};
	}

	private passLinks(path: readonly string[]): Record<string, TextureLink | null> {
		return this.linkAnalysis(path).pass;
	}

	/**
	 * The texture links and frame values of the document at `path`: the core sends what changed
	 * since the version this holds, and the rest stays as it was.
	 */
	private linkAnalysis(path: readonly string[]): LinkAnalysisHeld {
		const revision = this.analysis.value;
		// Every link of a graph asks for the same path's, which is not worth a key each.
		const recent = this.recentLinks;
		if (recent?.path === path && recent.held.revision === revision) return recent.held;
		const key = keyOf(path);
		const held = this.linkHeld.get(key);
		if (held?.revision === revision) {
			this.recentLinks = { path, held };
			return held;
		}
		const answer = this.read<LinkAnalysisWire>("linkAnalysis", {
			path,
			since: held?.version ?? null,
		});
		const next: LinkAnalysisHeld =
			held && !answer.full
				? held
				: { version: 0, revision, pass: {}, outputs: {}, frame: {} };
		Object.assign(next.pass, answer.pass);
		Object.assign(next.outputs, answer.outputs);
		Object.assign(next.frame, answer.frame);
		for (const id of answer.passRemoved) Reflect.deleteProperty(next.pass, id);
		for (const id of answer.outputsRemoved) Reflect.deleteProperty(next.outputs, id);
		for (const id of answer.frameRemoved) Reflect.deleteProperty(next.frame, id);
		next.version = answer.version;
		next.revision = revision;
		this.linkHeld.set(key, next);
		this.recentLinks = { path, held: next };
		return next;
	}

	/** The renders walk the whole graph from its outputs, so only a caller that needs them asks. */
	private passRenders(): Record<string, SocketRef> {
		return this.memo(
			"passRenders",
			() => this.read<Record<string, SocketRef>>("passRenders"),
			this.analysis.value,
		);
	}

	frameValueAnalysis(): FrameValueView {
		return {
			isFrameValue: (path, node, handle) =>
				this.linkAnalysis(path).outputs[node]?.[handle] === true,
			link: (path, edge) => this.linkAnalysis(path).frame[edge.id] ?? undefined,
		};
	}

	// ── Codegen ─────────────────────────────────────────────────────────────

	editableScopes(): string[] {
		return this.memo(
			"editableScopes",
			() => this.read<string[]>("editableScopes"),
			this.structure.value,
		);
	}

	/** The hash of everything the shader reads, uniform values included: it changes with any edit to the reachable graph. */
	reachableShaderHash(): string {
		return this.memo(
			"hash",
			() => this.read<string>("reachableShaderHash", {}),
			this.content.value,
		);
	}

	/**
	 * The shader's hash leaving out the uniform inputs of the render plan for
	 * `options`: it changes exactly when that plan has to be made again. Not
	 * memoised: making a plan can change which inputs the hash leaves out.
	 */
	planShaderHash(options: ShaderOptions = {}): string {
		return this.read<string>("planShaderHash", { options });
	}

	/**
	 * The caller owns the plan's `frame` and `player`: free them with
	 * `freeFrameProgram` and `free()` once they're no longer read.
	 */
	renderPlan(options: ShaderOptions = {}): RenderPlan {
		return this.renderPlanOf(options, false).plan;
	}

	/** `renderPlan`, with the JSON the core writes for the plan and its frame program. */
	renderPlanText(options: ShaderOptions = {}): { plan: RenderPlan; text: RenderPlanText } {
		const { plan, text } = this.renderPlanOf(options, true);
		return { plan, text: { plan: text.plan, frame: text.frame ?? "" } };
	}

	/**
	 * The plan's passes are written whole when `withText` is set, else the ones `heldPasses` holds
	 * come back as they are: the core names them by serial. The frame program's JSON is 7 MB on a
	 * large project: written only when `withText`.
	 */
	private renderPlanOf(
		options: ShaderOptions,
		withText: boolean,
	): { plan: RenderPlan; text: { plan: string; frame?: string } } {
		const parts = this.handle.renderPlanParts(JSON.stringify(options), withText);
		try {
			const json = parts.takeJson();
			const wire = JSON.parse(json) as Omit<RenderPlan, "frame" | "player" | "passes"> & {
				passes: WirePlanNode[];
			};
			const held = new Map<number, PassDecl>();
			const passes = resolvePasses(wire.passes, withText ? new Map() : this.heldPasses, held);
			const plan = { ...wire, passes, frame: parts.frame(), player: parts.player() };
			const text = { plan: json, frame: withText ? parts.frameJson() : undefined };
			// Taken once the caller has its plan. A failure after the core gave it out forgets the
			// passes on both sides.
			if (!withText) this.heldPasses = held;
			return { plan, text };
		} catch (error) {
			if (!withText) {
				this.heldPasses = new Map();
				this.handle.forgetPasses();
			}
			throw error;
		} finally {
			parts.free();
			this.releaseWhenIdle();
		}
	}

	/** Releases the core's retired plan once the caller has had its answer, in a later task. */
	private releaseWhenIdle() {
		if (this.releasePending) return;
		this.releasePending = true;
		setTimeout(() => {
			this.releasePending = false;
			if (!this.disposed) this.releaseRetiredPlan();
		}, 0);
	}

	planUniforms(options: ShaderOptions = {}): Record<string, UniformValue> {
		return this.read<Record<string, UniformValue>>("planUniforms", { options });
	}

	/**
	 * The uniform inputs of the render plan for `options` whose values changed
	 * since they were last given out, by the plan (`renderPlan`) or by this.
	 */
	planUniformChanges(options: ShaderOptions = {}): Record<string, UniformValue> {
		return this.read<Record<string, UniformValue>>("planUniformChanges", { options });
	}

	/** The key of a render plan's programs: plans with equal keys compile to the same pipelines. */
	planKey(options: ShaderOptions = {}): string {
		return this.handle.planKey(JSON.stringify(options));
	}

	/** The uniform inputs of a render plan: the inputs whose values are uniforms. */
	planUniformInputs(options: ShaderOptions = {}): Set<string> {
		return new Set(
			JSON.parse(this.handle.planUniformInputs(JSON.stringify(options))) as string[],
		);
	}

	/**
	 * The targets the project can't run on, and the nodes keeping it from each.
	 * Cached until a patch changes what the render plan reads, input values included.
	 */
	/**
	 * The files of a Custom Element export of the project, and the assets to copy
	 * into `assets/`. Refused, with the reasons, when a renderer can't run the project.
	 * Async: the first export loads the module that prints the code.
	 */
	async exportProject(options: ExportOptions): Promise<Export> {
		const wire = this.exportUnprinted(options);
		const jobs: PrintJob[] = [];
		const texts: { file: number; job: number }[] = [];
		const files: ExportFile[] = wire.files.map((file, index) => {
			if (file.contents.encoding === "base64") {
				return { path: file.path, contents: Uint8Array.fromBase64(file.contents.base64) };
			}
			if (file.print) {
				texts.push({ file: index, job: jobs.length });
				jobs.push({ file: file.path, source: file.contents.text, mode: file.print });
			}
			return { path: file.path, contents: file.contents.text };
		});
		// The core can't print in this build: Oxc is a module of its own, loaded on the first export.
		const printed = jobs.length > 0 ? await printTexts(jobs) : [];
		for (const { file, job } of texts) {
			const exported = files[file];
			if (exported) exported.contents = printed[job] ?? "";
		}
		return { assets: wire.assets, player: wire.player, tracking: wire.tracking, files };
	}

	/**
	 * The export `exportProject` prints: its files as written, each with what to print it as.
	 * It refuses what an export refuses, so it tells whether an export can be made, and why not.
	 */
	exportUnprinted(options: ExportOptions): ExportWire {
		return this.read<ExportWire>("exportProject", { options });
	}

	compatibility(): Incompatibility[] {
		return this.memo(
			"compatibility",
			() => this.read<Incompatibility[]>("compatibility"),
			this.content.value,
		);
	}

	/**
	 * The export's props: the root's interface inputs, each with the binding a
	 * player writes it through. Cached until a patch changes what the render
	 * plan reads, input values included.
	 */
	props(): PropsSchema {
		return this.memo("props", () => this.read<PropsSchema>("props"), this.content.value);
	}

	/** A group's label, by its reference. */
	definitionLabel(reference: string): string | undefined {
		return this.definition(reference)?.label;
	}

	/** A group printed as group text, memoised on the content revision. */
	groupAsText(reference: string): string {
		return this.memo(
			`groupAsText:${reference}`,
			() => this.read<{ source: string }>("groupAsText", { reference }).source,
			this.content.value,
		);
	}

	/** A document (by its definitions key) printed as group text, memoised on the content revision. */
	documentAsText(key: string): string {
		return this.memo(
			`documentAsText:${key}`,
			() => this.read<{ text: string }>("documentAsText", { document: key }).text,
			this.content.value,
		);
	}

	/** The errors of a group text edit at `path` (group ids from the root), or its notes when it compiles. Applies nothing. */
	groupTextCheck(text: string, path: readonly string[]): GroupTextCheck {
		return JSON.parse(this.handle.groupTextCheck(text, JSON.stringify(path))) as GroupTextCheck;
	}

	/**
	 * Applies a group text edit at `path` as one undo step. A text that doesn't
	 * compile applies nothing and returns its errors.
	 */
	groupTextApply(text: string, path: readonly string[]): GroupTextApply {
		const answer = JSON.parse(
			this.handle.groupTextApply(text, JSON.stringify(path)),
		) as GroupTextApply;
		if (answer.ok) this.applyPatch(answer.patch);
		return answer;
	}

	/** Completions at `offset`, a UTF-16 index into `text` as the editor counts it, for an edit at `path`. */
	groupTextCompletions(
		text: string,
		offset: number,
		path: readonly string[],
	): GroupTextCompletion[] {
		return JSON.parse(
			this.handle.groupTextCompletions(text, offset, JSON.stringify(path)),
		) as GroupTextCompletion[];
	}

	/**
	 * The diagnostics of `text` at `path`, lowered as `groupTextApply` lowers it, with
	 * UTF-16 ranges for the editor. Applies nothing.
	 */
	groupTextDiagnostics(text: string, path: readonly string[]): GroupTextSpanDiagnostic[] {
		return JSON.parse(
			this.handle.groupTextDiagnostics(text, JSON.stringify(path)),
		) as GroupTextSpanDiagnostic[];
	}

	/** The hover at `offset`, a UTF-16 index into `text`, or `null`. */
	groupTextHover(text: string, offset: number, path: readonly string[]): GroupTextHover | null {
		return JSON.parse(
			this.handle.groupTextHover(text, offset, JSON.stringify(path)),
		) as GroupTextHover | null;
	}

	/** The binding the name at `offset` resolves to within `text`, as a UTF-16 range, or `null`. */
	groupTextDefinition(
		text: string,
		offset: number,
		path: readonly string[],
	): { readonly from: number; readonly to: number } | null {
		return JSON.parse(this.handle.groupTextDefinition(text, offset, JSON.stringify(path))) as {
			readonly from: number;
			readonly to: number;
		} | null;
	}

	// ── Internals: queries, memos and keys ──────────────────────────────────

	/**
	 * A query's answer, parsed. The caller names its type: the core's answer
	 * shape is per query, not something this method can check.
	 */
	// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters -- the answer's type is the caller's
	private read<T>(kind: string, args?: Record<string, unknown>): T {
		return JSON.parse(this.handle.query(JSON.stringify({ kind, args }))) as T;
	}

	/**
	 * Memoised on the revision that decides the answer: `structure` for what
	 * types, zones and links derive from, `content` for what also reads input
	 * values. Positions, selection, the camera and history never reach a memo.
	 */
	private memo<T>(key: string, compute: () => T, revision: number): T {
		const stamp = String(revision);
		const known = this.memos.get(key);
		if (known?.version === stamp) return known.value as T;
		const value = compute();
		this.memos.set(key, { version: stamp, value });
		return value;
	}

	/**
	 * Drops the memos that name a removed node or definition. Keys are JSON
	 * paths or `kind:id` strings, so the ids are matched as whole tokens.
	 */
	private forgetMemos(removed: ReadonlySet<string>) {
		for (const key of this.memos.keys()) {
			if (key.split(/[:,[\]"]/).some((token) => removed.has(token))) this.memos.delete(key);
		}
	}

	private keyOfDocument(doc: HydratedGraphDocument): string {
		for (const [key, candidate] of this.state.project.definitions) {
			if (candidate === doc) return key;
		}
		throw new Error("the document isn't one of this project's");
	}
}

// ── Pure helpers ──────────────────────────────────────────────────────────

/** The text as JSON, for a saved project; `invalid-json` when it isn't. */
function readJson(text: string): LoadResult<GraphProject> {
	try {
		return ok(JSON.parse(text) as GraphProject);
	} catch {
		return err({ kind: "invalid-json" });
	}
}

/** A plain, non-reactive document holding `content`'s fields, or an empty one. */
function createPlainDocument(content?: HydratedGraphDocument): HydratedGraphDocument {
	return {
		nodes: content?.nodes ?? [],
		edges: content?.edges ?? [],
		nodesById: content?.nodesById ?? new Map<string, GraphNode>(),
		edgesBySource: content?.edgesBySource ?? new Map<string, GraphEdge[]>(),
		edgesByTarget: content?.edgesByTarget ?? new Map<string, GraphEdge[]>(),
		label: content?.label,
		locked: content?.locked ?? false,
		viewport: content?.viewport,
		typeVariables: content?.typeVariables ?? [],
		inputs: content?.inputs ?? [],
		outputs: content?.outputs ?? [],
		defaults: content?.defaults ?? {},
	};
}

/**
 * Fills `target` with the content of `doc`. A node that was in `before` as the same type keeps
 * the size a front end measured for it: a front end that draws links only for nodes it has
 * measured would otherwise draw none until it measured them all again.
 */
function hydrateInto(
	target: HydratedGraphDocument,
	doc: GraphDocument,
	before?: HydratedGraphDocument,
): HydratedGraphDocument {
	target.nodes = doc.nodes.map((node) => {
		const hydrated = hydrateNode(node);
		const previous = before?.nodesById.get(node.id);
		return previous?.measured !== undefined && previous.type === node.type
			? { ...hydrated, measured: previous.measured }
			: hydrated;
	});
	target.edges = doc.edges;
	indexDocument(target);
	Object.assign(target, metaOf(doc));
	return target;
}

/** The library's own documents by reference, each hydrated on first use and shared by every model. */
const sharedLibrary = new Map<string, HydratedGraphDocument>();

let libraryReferences: ReadonlySet<string> | undefined;

function isLibraryDocument(reference: string): boolean {
	libraryReferences ??= new Set(standardLibrary.map((entry) => entry.ref));
	return libraryReferences.has(reference);
}

function sharedLibraryDocument(reference: string): HydratedGraphDocument {
	let shared = sharedLibrary.get(reference);
	if (!shared) {
		const doc = JSON.parse(core().libraryDefinition(reference)) as GraphDocument;
		shared = hydrateInto(createPlainDocument(), doc);
		sharedLibrary.set(reference, shared);
	}
	return shared;
}

/** The library's own document of the group `id` at its latest version: what projects share. */
export function libraryGroupDocument(id: string): HydratedGraphDocument {
	const entry = standardLibrary.find((e) => e.id === id);
	if (!entry) throw new Error(`no standard-library group "${id}"`);
	return sharedLibraryDocument(entry.ref);
}

function emptyProject(): GraphProject {
	return { definitions: { [ROOT_ID]: { nodes: [], edges: [] } } };
}

function keyOf(path: readonly string[]): string {
	return JSON.stringify(path);
}

function hydrateNode(node: GraphDocumentNode): GraphNode {
	const { id, type, data, position, group, frame } = node;
	return {
		id,
		type,
		data,
		position,
		...(group ? { group } : {}),
		...(frame ? { frame } : {}),
		...(NON_DELETABLE_TYPES.has(type) ? { deletable: false } : {}),
	};
}

function metaFromWire(meta: DocumentMetaWire): DocumentMeta {
	return {
		label: meta.label ?? undefined,
		locked: meta.locked,
		viewport: meta.viewport ?? undefined,
		typeVariables: meta.typeVariables,
		inputs: meta.inputs,
		outputs: meta.outputs,
		defaults: meta.defaults,
	};
}

function metaOf(doc: GraphDocument): DocumentMeta {
	return {
		label: doc.label,
		locked: doc.locked ?? false,
		viewport: doc.viewport,
		typeVariables: doc.typeVariables ?? [],
		inputs: doc.inputs ?? [],
		outputs: doc.outputs ?? [],
		defaults: doc.defaults ?? {},
	};
}

/** Lookup maps rebuilt after the nodes or edges are reassigned, as `indexDocument` does. */
function indexDocument(doc: HydratedGraphDocument) {
	doc.nodesById = new Map(doc.nodes.map((node) => [node.id, node]));
	indexEdges(doc);
}

/** The lookups of the document's links. */
function indexEdges(doc: HydratedGraphDocument) {
	const edgesBySource = new Map<string, GraphEdge[]>();
	const edgesByTarget = new Map<string, GraphEdge[]>();
	for (const edge of doc.edges) {
		push(edgesBySource, edge.source, edge);
		push(edgesByTarget, edge.target, edge);
	}
	doc.edgesBySource = edgesBySource;
	doc.edgesByTarget = edgesByTarget;
}

function push<K, V>(map: Map<K, V[]>, key: K, value: V) {
	const list = map.get(key);
	if (list) list.push(value);
	else map.set(key, [value]);
}

/**
 * Applies a document's changes: upserted items replace their entries in place,
 * new ones are appended, removed ones go. A node keeps its UI-only fields. A
 * list or lookup that didn't change keeps its object.
 */
function mergeDocument(doc: HydratedGraphDocument, change: DocumentChange) {
	const touchedNodes: GraphNode[] = [];
	const nodes = mergeById(
		doc.nodes,
		(id) => doc.nodesById.has(id),
		change.nodes.map(hydrateNode),
		change.removedNodeIds,
		(previous, next) => {
			const kept = {
				...next,
				data: keepEqual(previous.data, next.data),
				...(next.group ? { group: keepEqual(previous.group, next.group) } : {}),
			};
			return previous.selected === undefined &&
				previous.width === undefined &&
				previous.height === undefined &&
				previous.measured === undefined
				? kept
				: {
						...kept,
						selected: previous.selected,
						width: previous.width,
						height: previous.height,
						measured: previous.measured,
					};
		},
		touchedNodes,
	);
	if (nodes !== doc.nodes) {
		// Only what changed is written into the copy of the lookup.
		const byId = new Map(doc.nodesById);
		for (const id of change.removedNodeIds) byId.delete(id);
		for (const node of touchedNodes) byId.set(node.id, node);
		doc.nodes = nodes;
		doc.nodesById = byId;
	}
	if (change.edges.length > 0 || change.removedEdgeIds.length > 0) {
		const touchedEdges: GraphEdge[] = [];
		const before = doc.edges;
		const edges = mergeById<GraphEdge>(
			before,
			(id) => before.some((edge) => edge.id === id),
			change.edges,
			change.removedEdgeIds,
			(previous, next) =>
				previous.selected === undefined ? next : { ...next, selected: previous.selected },
			touchedEdges,
		);
		doc.edges = edges;
		if (
			change.removedEdgeIds.length === 0 &&
			edges.length === before.length + touchedEdges.length
		) {
			// Only new links: each is added to the lists of its ends, the others keep theirs.
			const bySource = new Map(doc.edgesBySource);
			const byTarget = new Map(doc.edgesByTarget);
			for (const edge of touchedEdges) {
				bySource.set(edge.source, [...(bySource.get(edge.source) ?? []), edge]);
				byTarget.set(edge.target, [...(byTarget.get(edge.target) ?? []), edge]);
			}
			doc.edgesBySource = bySource;
			doc.edgesByTarget = byTarget;
		} else {
			indexEdges(doc);
		}
	}
}

/** `previous` while `next` says the same, so what was derived from it stays. */
function keepEqual<T>(previous: T | undefined, next: T): T {
	return JSON.stringify(previous) === JSON.stringify(next) ? (previous as T) : next;
}

export function sameItems(a: readonly string[], b: readonly string[]): boolean {
	return a.length === b.length && a.every((item, i) => item === b[i]);
}

function mergeById<T extends { id: string }>(
	list: T[],
	exists: (id: string) => boolean,
	upserts: readonly T[],
	removed: readonly string[],
	carry: (previous: T, next: T) => T,
	/** Receives each item the merge wrote: a carried one, or an added one. */
	touched: T[],
): T[] {
	if (upserts.length === 0 && removed.length === 0) return list;
	if (removed.length === 0) {
		const existing = upserts.filter((item) => exists(item.id));
		if (existing.length === 0) {
			touched.push(...upserts);
			return [...list, ...upserts];
		}
		if (existing.length === upserts.length) {
			const replacements = new Map(upserts.map((item) => [item.id, item]));
			return list.map((item) => {
				const next = replacements.get(item.id);
				if (!next) return item;
				const carried = carry(item, next);
				touched.push(carried);
				return carried;
			});
		}
	}
	const replacements = new Map(upserts.map((item) => [item.id, item]));
	const gone = new Set(removed);
	const present = new Set<string>();
	const merged: T[] = [];
	for (const item of list) {
		if (gone.has(item.id)) continue;
		present.add(item.id);
		const next = replacements.get(item.id);
		if (next) {
			const carried = carry(item, next);
			touched.push(carried);
			merged.push(carried);
		} else merged.push(item);
	}
	for (const item of upserts) {
		if (!present.has(item.id)) {
			touched.push(item);
			merged.push(item);
		}
	}
	return merged;
}

/** A plan's node as the core's plan JSON has it: a pass with its `serial` when new, `kept` when the front end holds it. */
type WirePlanNode =
	| { kept: number }
	| (PassDecl & { serial?: number })
	| (Omit<LoopDecl, "start" | "body" | "next"> & {
			start: WirePlanNode[];
			body: WirePlanNode[];
			next: WirePlanNode[];
	  })
	| CopyDecl;

/**
 * The plan's nodes with each pass resolved: a `kept` pass is the object `held` has for it, a new
 * one loses its `serial` and is recorded in `held`. Throws when `held` lacks a pass the core kept.
 */
function resolvePasses(
	nodes: WirePlanNode[],
	held: ReadonlyMap<number, PassDecl>,
	seen: Map<number, PassDecl>,
): PlanNode[] {
	return nodes.map((node): PlanNode => {
		if ("kept" in node) {
			const pass = held.get(node.kept);
			if (!pass)
				throw new Error(
					`the core kept pass ${String(node.kept)}, which no plan given out holds`,
				);
			seen.set(node.kept, pass);
			return pass;
		}
		if (node.kind === "loop") {
			return {
				...node,
				start: resolvePasses(node.start, held, seen),
				body: resolvePasses(node.body, held, seen),
				next: resolvePasses(node.next, held, seen),
			};
		}
		if (node.kind === "copy") return node;
		if (node.serial === undefined) return node;
		const { serial, ...pass } = node;
		seen.set(serial, pass);
		return pass;
	});
}
