import {
	type Asset,
	type Bundle,
	BUNDLE_EXTENSIONS,
	type BundleKind,
	type Command,
	defaultScene,
	defaultScreen,
	defaultSettings,
	err,
	type GraphEdge,
	GraphModel,
	type GraphModelState,
	type GraphNode,
	type GraphProject,
	type GroupEntry,
	type GroupsFile,
	type HistoryCounts,
	type HydratedGraphDocument,
	type LoadError,
	type LoadResult,
	MAX_BUNDLE_BYTES,
	type NodeClipboard,
	type NodePath,
	ok,
	packBundle,
	parseGroups,
	type Point,
	unpackBundle,
	verifiedFiles,
} from "$core";
import { getContext, setContext } from "svelte";
import { SvelteMap, SvelteSet } from "svelte/reactivity";

import { AssetFiles, describeAsset } from "./assets";
import type { RunGroup } from "./code/runner";
import type { SettingsPage } from "./components/settings/pages";
import { ReactiveGraphDocument } from "./reactive-document.svelte";
import { downloadFile } from "./utils";

/**
 * The editor's graph: `$core`'s `GraphModel` made reactive (its state,
 * documents and history counts are Svelte state), plus what only an
 * interactive editor needs: settings sheets and browser file I/O.
 */
export class GraphManager extends GraphModel {
	readonly assetFiles = new AssetFiles();

	constructor(project: GraphProject = defaultScene, options?: { sequentialIds?: boolean }) {
		super(project, options);
	}

	protected override createState(): GraphModelState {
		const state = $state<GraphModelState>({
			// eslint-disable-next-line svelte/prefer-svelte-reactivity -- Map is reassigned, not mutated
			project: { definitions: new Map() },
			settings: defaultSettings(),
			assets: [],
			screen: defaultScreen(),
			activeArea: null,
			selectedNodeIds: [],
			path: [],
		});
		return state;
	}

	protected override createVersion(): { value: number } {
		const version = $state({ value: 0 });
		return version;
	}

	protected override createDocument(): HydratedGraphDocument {
		return new ReactiveGraphDocument();
	}

	protected override createHistoryCounts(): HistoryCounts {
		const counts = $state({ undo: 0, redo: 0 });
		return counts;
	}

	// ── Sheets ──────────────────────────────────────────────────────────────

	/** The node whose sheet is open, if any. */
	sheetNodeId = $state<string | null>(null);

	/** The page of the settings dialog shown, or null while it's closed. */
	settingsPage = $state<SettingsPage | null>(null);

	/** Open (or toggle closed) a node's sheet. */
	openSheet(nodeId: string) {
		this.sheetNodeId = this.sheetNodeId === nodeId ? null : nodeId;
	}

	// ── Canvas ──────────────────────────────────────────────────────────────

	/**
	 * The graph area the user last used. The core keeps its own active area,
	 * which commands act on; it has no command to set it yet.
	 */
	focusedArea = $state<string | null>(null);

	/**
	 * Show a node: the area last used (or the first graph area) enters the
	 * groups it's in, then selects the node. Commands act on that area.
	 */
	revealNode(node: NodePath) {
		const areaId = this.focusedArea ?? this.graphAreas()[0]?.id;
		if (!areaId) return;
		this.focusedArea = areaId;
		this.setActiveArea(areaId);
		this.apply({ kind: "setAreaPath", args: { id: areaId, path: node.path } });
		this.apply({ kind: "selectNodes", args: { nodeIds: [node.node] } });
	}

	/** A node's label, read from the document its path leads to. */
	labelOfNode(node: NodePath): string {
		const label = this.documentAt(node.path).nodesById.get(node.node)?.data.label;
		return label ?? this.defaultNodeLabel(node.node);
	}

	/**
	 * Takes what SvelteFlow changed in a document's nodes: moves and selection
	 * are edits; each node's size is the editor's own, kept on the node.
	 */
	syncNodes(definitionRef: string, nodes: readonly GraphNode[]) {
		const current = this.project.definitions.get(definitionRef);
		if (!current) return;
		const moves: { offset: Point; from: Record<string, Point> }[] = [];
		const selected: string[] = [];
		for (const node of nodes) {
			const before = current.nodesById.get(node.id);
			if (!before) continue;
			if (node.selected) selected.push(node.id);
			const offset = {
				x: node.position.x - before.position.x,
				y: node.position.y - before.position.y,
			};
			if (offset.x === 0 && offset.y === 0) continue;
			let move = moves.find((m) => m.offset.x === offset.x && m.offset.y === offset.y);
			if (!move) {
				move = { offset, from: {} };
				moves.push(move);
			}
			move.from[node.id] = before.position;
		}
		for (const { offset, from } of moves) {
			this.apply({ kind: "moveNodes", args: { from, offset } });
		}
		const selectedBefore = current.nodes.filter((n) => n.selected).map((n) => n.id);
		if (!sameIds(selectedBefore, selected)) {
			this.apply({ kind: "selectNodes", args: { nodeIds: selected } });
		}
		this.mirrorSizes(definitionRef, nodes);
	}

	/** Takes what SvelteFlow changed in a document's edges: only their selection, which is the editor's. */
	syncEdges(definitionRef: string, edges: readonly GraphEdge[]) {
		const current = this.project.definitions.get(definitionRef);
		if (!current) return;
		const selected = new SvelteSet(edges.filter((e) => e.selected).map((e) => e.id));
		if (current.edges.every((e) => (e.selected ?? false) === selected.has(e.id))) return;
		const next = current.edges.map((e) =>
			(e.selected ?? false) === selected.has(e.id)
				? e
				: { ...e, selected: selected.has(e.id) },
		);
		current.edges = next;
		current.edgesBySource = indexBy(next, (e) => e.source);
		current.edgesByTarget = indexBy(next, (e) => e.target);
	}

	/** Each node's size as SvelteFlow measured it, when that changed. */
	private mirrorSizes(definitionRef: string, nodes: readonly GraphNode[]) {
		const current = this.project.definitions.get(definitionRef);
		if (!current) return;
		const sized = new SvelteMap(nodes.map((n) => [n.id, n]));
		const next = current.nodes.map((node) => {
			const value = sized.get(node.id);
			if (!value) return node;
			if (
				value.width === node.width &&
				value.height === node.height &&
				value.measured?.width === node.measured?.width &&
				value.measured?.height === node.measured?.height
			)
				return node;
			return {
				...node,
				width: value.width,
				height: value.height,
				measured: value.measured,
			};
		});
		if (next.every((node, i) => node === current.nodes[i])) return;
		current.nodes = next;
		current.nodesById = new SvelteMap(next.map((n) => [n.id, n]));
	}

	// ── Layout ──────────────────────────────────────────────────────────────

	/** The canvases of the graph areas mounted, by area id. */
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- registered by canvases as they mount, read on demand
	readonly canvases = new Map<string, GraphCanvas>();

	/** The active graph area's canvas, while one is mounted. */
	get canvas(): GraphCanvas | null {
		return (this.activeArea === null ? undefined : this.canvases.get(this.activeArea)) ?? null;
	}

	/**
	 * Layouts place nodes by the sizes SvelteFlow measured for drawn nodes; the
	 * core estimates the rest.
	 */
	layoutDocument(definitionRef: string | null = null) {
		return this.apply({
			kind: "layoutDocument",
			args: { definitionRef, options: { measured: this.measuredSizes() } },
		});
	}

	layoutSelection() {
		return this.apply({
			kind: "layoutSelection",
			args: { options: { measured: this.measuredSizes() } },
		});
	}

	layoutProject() {
		return this.apply({
			kind: "layoutProject",
			args: { options: { measured: this.measuredSizes() } },
		});
	}

	private measuredSizes(): Record<string, { width: number; height: number }> {
		const sizes: Record<string, { width: number; height: number }> = {};
		for (const doc of this.project.definitions.values()) {
			for (const node of doc.nodes) {
				const { width, height } = node.measured ?? {};
				if (width !== undefined && height !== undefined) sizes[node.id] = { width, height };
			}
		}
		return sizes;
	}

	// ── Clipboard ───────────────────────────────────────────────────────────

	/** Nodes last copied or cut, shared by every graph area. */
	clipboard = $state.raw<NodeClipboard | null>(null);

	copy(nodeIds: Iterable<string>): boolean {
		const clipboard = this.copyNodes(nodeIds);
		if (clipboard) this.clipboard = clipboard;
		return clipboard !== undefined;
	}

	cut(nodeIds: string[]) {
		if (!this.isLocked && this.copy(nodeIds))
			this.apply({ kind: "deleteNodes", args: { nodeIds } });
	}

	/** Paste the clipboard into the active document (see `pasteNodes`). Returns the new ids. */
	paste(position?: { x: number; y: number }): string[] {
		return this.clipboard
			? (this.apply({
					kind: "pasteNodes",
					args: { clipboard: this.clipboard, position },
				}) as string[])
			: [];
	}

	// ── Files ───────────────────────────────────────────────────────────────

	/** Download a bundle of `kind` holding `json` and the files of `assets`. */
	private async downloadBundle(
		kind: BundleKind,
		name: string,
		json: string,
		assets: readonly Asset[],
	) {
		const files: [string, Uint8Array][] = [];
		for (const asset of assets) {
			const file = this.assetFiles.get(asset.id);
			if (file) files.push([asset.file, new Uint8Array(await file.arrayBuffer())]);
		}
		downloadFile(
			`${name}${BUNDLE_EXTENSIONS[kind]}`,
			new Blob([packBundle({ kind, json, files })], { type: "application/zip" }),
		);
	}

	/**
	 * What went wrong with files the user gave, a sentence each, for them to
	 * read. Replaced, never mutated.
	 */
	fileProblems = $state.raw<readonly string[]>([]);

	private reportFile(name: string, error: LoadError) {
		console.error(`[graph] can't read ${name}`, error);
		this.fileProblems = [...this.fileProblems, `${name}: ${describeLoadError(error)}`];
	}

	private reportAltered(name: string, altered: readonly Asset[]) {
		if (altered.length === 0) return;
		const names = altered.map((asset) => asset.name).join(", ");
		this.fileProblems = [
			...this.fileProblems,
			`${name}: these files aren't what the bundle says they are, so they were left out: ${names}.`,
		];
	}

	private static async readBundle(file: File, kind: BundleKind): Promise<LoadResult<Bundle>> {
		if (file.size > MAX_BUNDLE_BYTES) return err({ kind: "too-large", what: "the bundle" });
		try {
			return ok(unpackBundle(new Uint8Array(await file.arrayBuffer()), kind));
		} catch (error) {
			return err({
				kind: "failed",
				message: error instanceof Error ? error.message : String(error),
			});
		}
	}

	/**
	 * The name of the project's file: the one it was uploaded from or last saved
	 * as, or null while it has neither.
	 */
	fileName = $state<string | null>(null);

	/** Download the project as a bundle and remember it as saved. Returns the file's name. */
	async save(): Promise<string> {
		const name = `webGpuNodesProject${BUNDLE_EXTENSIONS.project}`;
		await this.downloadBundle(
			"project",
			"webGpuNodesProject",
			this.getProjectJson(),
			this.assets,
		);
		this.apply({ kind: "markSaved" });
		this.fileName = name;
		return name;
	}

	/** Load a project bundle picked by the user; failing leaves the project as it was. */
	async upload(file: File): Promise<boolean> {
		const bundle = await GraphManager.readBundle(file, "project");
		const project = bundle.ok ? this.parseProject(bundle.value.json) : bundle;
		if (!bundle.ok || !project.ok) {
			if (!project.ok) this.reportFile(file.name, project.error);
			return false;
		}
		const assets = project.value.assets ?? [];
		const { files, altered } = verifiedFiles(bundle.value, assets);
		const loaded = this.replaceProject(bundle.value.json);
		if (!loaded.ok) {
			this.reportFile(file.name, loaded.error);
			return false;
		}
		this.fileName = file.name;
		this.assetFiles.reset(
			assets.flatMap((asset): [string, Blob][] => {
				const data = files.get(asset.id);
				return data ? [[asset.id, new Blob([data], { type: asset.mime })]] : [];
			}),
		);
		this.reportAltered(file.name, altered);
		return true;
	}

	/**
	 * Add files as assets, skipping what isn't media; a file already imported
	 * gives its existing asset, finding it its file if it had none. Returns
	 * the assets, in the files' order.
	 */
	async importFiles(files: readonly File[]): Promise<Asset[]> {
		const imported: Asset[] = [];
		for (const file of files) {
			const asset = await describeAsset(file, crypto.randomUUID());
			if (!asset) {
				this.fileProblems = [
					...this.fileProblems,
					`${file.name}: it isn't an image or video this editor can read.`,
				];
				continue;
			}
			const existing = this.assetByHash(asset.hash);
			if (existing) {
				if (!this.assetFiles.get(existing.id)) this.assetFiles.set(existing.id, file);
				imported.push(existing);
				continue;
			}
			this.assetFiles.set(asset.id, file);
			this.apply({ kind: "addAsset", args: { asset } });
			imported.push(asset);
		}
		return imported;
	}

	/** Give an asset another file of the same kind; returns whether it did. */
	async replaceAssetFile(id: string, file: File): Promise<boolean> {
		const current = this.asset(id);
		const asset = await describeAsset(file, id);
		if (!current || asset?.kind !== current.kind) {
			this.fileProblems = [
				...this.fileProblems,
				`${file.name}: it can't replace this asset, being unreadable or of another kind.`,
			];
			return false;
		}
		this.assetFiles.set(id, file);
		this.apply({ kind: "replaceAsset", args: { asset: { ...asset, name: current.name } } });
		return true;
	}

	/** Download a group, the user groups it nests and their assets as a groups bundle. */
	async exportGroup(definitionRef: string) {
		const { name, json, assets } = this.exportGroups(definitionRef);
		await this.downloadBundle("groups", name, json, assets);
	}

	/**
	 * Import the groups (and their assets) of groups bundles picked by the
	 * user. A file that can't be read is left out; the others come in together.
	 */
	async importGroupFiles(files: readonly File[]) {
		const bundles: Bundle[] = [];
		const groups: GroupsFile[] = [];
		const names: string[] = [];
		for (const file of files) {
			const bundle = await GraphManager.readBundle(file, "groups");
			const parsed = bundle.ok ? parseGroups(bundle.value.json) : bundle;
			if (!bundle.ok || !parsed.ok) {
				if (!parsed.ok) this.reportFile(file.name, parsed.error);
				continue;
			}
			const { altered } = verifiedFiles(bundle.value, parsed.value.assets);
			this.reportAltered(file.name, altered);
			names.push(file.name);
			bundles.push(bundle.value);
			groups.push({
				...parsed.value,
				assets: parsed.value.assets.filter((asset) => !altered.includes(asset)),
			});
		}
		if (groups.length === 0) return;

		const result = this.apply({
			kind: "importGroups",
			args: { files: groups },
		}) as ImportResult;
		if (!result.ok) {
			this.reportFile(names.join(", "), result.error);
			return;
		}
		for (const { asset, source } of result.value.added) {
			const data = bundles[source.bundle]?.file(source.path);
			if (data) this.assetFiles.set(asset.id, new Blob([data], { type: asset.mime }));
		}
		const { missing } = result.value;
		if (missing.length > 0) {
			console.warn("[graph] imported groups have missing dependencies:", missing);
			this.fileProblems = [
				...this.fileProblems,
				`${String(missing.length)} imported groups rely on groups that weren't in the bundles.`,
			];
		}
	}

	/**
	 * Shows a code pane in the active area: on a group, its source; with no group, a
	 * new script.
	 */
	openCodePane(definition?: string): void {
		const area = this.activeArea ?? this.screen.areas[0]?.id;
		if (!area) return;
		this.apply({
			kind: "setAreaEditor",
			args: {
				id: area,
				editor: definition ? { type: "code", definition } : { type: "code" },
			},
		});
	}

	/**
	 * Imports the groups a code script defined. A group already in the project is
	 * replaced in place, so its instances update; the others are imported. Each keeps
	 * the script as its source. A group already in the project that wasn't made by
	 * code is refused, and left as it is. One undo step.
	 *
	 * Returns the groups refused, by the script's id for them.
	 */
	importCodeGroups(groups: readonly RunGroup[], source: string): RunGroup[] {
		if (groups.length === 0) return [];
		const imported: GroupEntry[] = [];
		const replaced: Command[] = [];
		const refused: RunGroup[] = [];
		for (const group of groups) {
			const { id, entry } = group;
			const existing = this.state.project.definitions.get(id);
			if (existing && existing.source === undefined) {
				refused.push(group);
				continue;
			}
			const definition: GroupEntry["definition"] = {
				...entry.definition,
				label: entry.label,
				locked: true,
				source,
			};
			if (existing) {
				replaced.push({
					kind: "replaceDefinition",
					args: { definitionRef: id, definition },
				});
			} else {
				imported.push({ ...entry, id, definition });
			}
		}
		const ops: Command[] = [
			...(imported.length > 0
				? [
						{
							kind: "importGroups" as const,
							args: { files: [{ groups: imported, assets: [] }] },
						},
					]
				: []),
			...replaced,
		];
		this.apply({ kind: "batch", args: { ops } });
		return refused;
	}
}

function sameIds(a: readonly string[], b: readonly string[]): boolean {
	return a.length === b.length && a.every((id) => b.includes(id));
}

function indexBy<T>(items: readonly T[], key: (item: T) => string): SvelteMap<string, T[]> {
	const index = new SvelteMap<string, T[]>();
	for (const item of items) {
		const k = key(item);
		index.set(k, [...(index.get(k) ?? []), item]);
	}
	return index;
}

export type GraphCanvas = {
	/** Frame every node of the document in view. */
	fitView(): Promise<void>;
};

/** `importGroups`' answer: what came in, and the dependencies that didn't. */
type ImportResult =
	| {
			ok: true;
			value: {
				added: { asset: Asset; source: { bundle: number; path: string } }[];
				missing: string[];
			};
	  }
	| { ok: false; error: LoadError };

/** What a file problem says, for the user to read. */
function describeLoadError(error: LoadError): string {
	switch (error.kind) {
		case "too-large":
			return `It's too large: ${error.what}.`;
		case "not-a-bundle":
			return "It isn't a bundle of this kind.";
		case "missing-json":
			return `The bundle has no ${error.name}.`;
		case "invalid-json":
			return "Its JSON can't be read.";
		case "invalid-schema":
			return "Its contents aren't what this editor saves.";
		case "invalid-graph":
			return "Its graphs break the editor's rules, so it may be damaged or crafted.";
		case "failed":
			return `It couldn't be opened: ${error.message}`;
	}
}

// ── Context helpers ──────────────────────────────────────────────────────────

const KEY = Symbol("graph-manager");

export function setGraphManager(m: GraphManager) {
	setContext(KEY, m);
}

export function getGraphManager(): GraphManager {
	return getContext<GraphManager>(KEY);
}
