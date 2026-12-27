import {
	type Box,
	type GraphEdge,
	type GraphNode,
	type HydratedGraphDocument,
	type PathLabelWire,
	type Point,
	sameItems,
	type Viewport,
} from "$core";
import { createContext } from "svelte";

import type { DocumentView } from "./document-view";
import {
	centerOf,
	dropTargets,
	frameAt,
	frameBoxes,
	type FrameDrag,
	placeFrames,
	startFrameDrag,
} from "./geometry/frame-boxes";
import { rectOf } from "./geometry/node-boxes";
import type { GraphManager } from "./graph-manager.svelte";

const NO_PATH: string[] = [];

/**
 * One graph area's view of the project: the document its path leads to,
 * edited through the model. Reads follow the area's own path, so areas show
 * different documents (or one group entered through different instances)
 * side by side; commands act on the active area, which this one becomes
 * whenever it's used.
 */
export class GraphView implements DocumentView {
	/** Kept while the area's path is the same array, so nodes reading it don't redraw. */
	readonly path: string[];
	readonly document: HydratedGraphDocument;
	readonly definitionRef: string;
	readonly locked: boolean;

	/**
	 * Nodes being dragged that the drop puts in a frame: frames are drawn
	 * around what else they hold meanwhile.
	 */
	private loose = $state.raw<ReadonlySet<string> | undefined>(undefined);
	/** The frame a drag would drop its nodes in. */
	dropFrame = $state<string | null>(null);

	/** Where each frame of the document is drawn, by id. */
	readonly frameBoxes: ReadonlyMap<string, Box>;
	/** The document's nodes, each frame's header at the top of its box. */
	private readonly placedNodes: GraphNode[];
	/** Links to sockets their nodes don't have as seen from here: kept, not drawn. */
	private readonly unavailable: ReadonlySet<string>;
	private readonly shownEdges: GraphEdge[];
	/**
	 * SvelteFlow lays links out again only when the nodes it's given change,
	 * and tells that it measured handles by writing the nodes back. A write
	 * that changes nothing here must still hand it a new array, or links laid
	 * out before the handles were measured stay undrawn.
	 */
	private nodesWritten = $state(0);
	private readonly shownNodes: GraphNode[];
	/** The nodes SvelteFlow has written back with a size it measured. */
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- read where `shownNodes` derives, which a write triggers through `nodesWritten`
	private measuredByFlow = new Set<string>();

	constructor(
		private graph: GraphManager,
		readonly areaId: string,
	) {
		let path = NO_PATH;
		this.path = $derived.by(() => {
			const next = graph.graphArea(areaId)?.editor.path ?? NO_PATH;
			if (!sameItems(next, path)) path = next;
			return path;
		});
		this.document = $derived(graph.documentAt(this.path));
		this.definitionRef = $derived(graph.definitionRefAt(this.path));
		this.locked = $derived(graph.isLockedAt(this.path));
		this.frameBoxes = $derived.by(() => {
			const doc = this.document;
			return frameBoxes(
				doc,
				graph.frameAnalysis(doc),
				graph.zoneAnalysis(doc),
				(id) => graph.nodeLabel(id),
				this.loose,
			);
		});
		this.placedNodes = $derived(placeFrames(this.document.nodes, this.frameBoxes));
		this.shownNodes = $derived.by(() => {
			// eslint-disable-next-line @typescript-eslint/no-unused-expressions -- read to depend on writes
			this.nodesWritten;
			// SvelteFlow redraws links after measuring a node only when the size it
			// measures differs from the one it's given: a node it hasn't measured, such
			// as one in a document just entered, goes without the size kept from when
			// it was last drawn.
			const shown = this.placedNodes.map((node) =>
				node.measured === undefined || this.measuredByFlow.has(node.id)
					? node
					: { ...node, measured: undefined },
			);
			if (this.measuredByFlow.size > 0) {
				// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local to this derivation
				const present = new Set(shown.map((node) => node.id));
				for (const id of this.measuredByFlow) {
					if (!present.has(id)) this.measuredByFlow.delete(id);
				}
			}
			return shown;
		});
		this.unavailable = $derived(graph.unavailableLinks(this.document, this.path));
		this.shownEdges = $derived.by(() => {
			const unavailable = this.unavailable;
			const edges = this.document.edges;
			return unavailable.size === 0 ? edges : edges.filter((e) => !unavailable.has(e.id));
		});
	}

	// ── Dragging in and out of frames ───────────────────────────────────────
	// A dragged frame takes what it holds along. Nodes dragged stay in their
	// frame, which follows them, unless the drag detaches them (Alt held):
	// their frames then shrink around what else they hold. The drop puts
	// each node that's free (detached, or in no frame) in the innermost frame
	// it's dropped on, or in none.

	private drag: { frames: FrameDrag; detach: boolean } | null = null;

	/** The nodes of `drag` the drop puts in a frame. */
	private static free(drag: FrameDrag, detach: boolean): ReadonlySet<string> {
		return detach ? drag.loose : drag.unframed;
	}

	startDrag(nodeIds: readonly string[], detach = false) {
		this.activate();
		const frames = startFrameDrag(
			this.document,
			this.graph.frameAnalysis(this.document),
			nodeIds,
		);
		this.drag = { frames, detach };
		this.loose = GraphView.free(frames, detach);
	}

	/** Follow the node `anchorId` of the drag, now at `position`; `detach` while Alt is held. */
	moveDrag(anchorId: string, position: { x: number; y: number }, detach: boolean) {
		const drag = this.drag;
		const start = drag?.frames.from.get(anchorId);
		if (!drag || !start) return;
		const { inside, moving } = drag.frames;
		if (drag.detach !== detach) {
			drag.detach = detach;
			this.loose = GraphView.free(drag.frames, detach);
		}
		if (inside.size > 0) {
			this.graph.apply({
				kind: "moveNodes",
				args: {
					from: Object.fromEntries(inside),
					offset: { x: position.x - start.x, y: position.y - start.y },
				},
			});
		}
		const anchor = this.document.nodesById.get(anchorId);
		const frames = this.graph.frameAnalysis(this.document);
		this.dropFrame =
			anchor && this.loose?.has(anchorId)
				? frameAt(this.frameBoxes, frames, centerOf(rectOf(anchor)), moving)
				: null;
	}

	endDrag() {
		const drag = this.drag;
		if (!drag) return;
		this.dropInFrames([...GraphView.free(drag.frames, drag.detach)], drag.frames.moving);
		this.drag = null;
		this.loose = undefined;
		this.dropFrame = null;
	}

	/** End the drag where it started, leaving every node in its frame. */
	cancelDrag() {
		const drag = this.drag;
		if (!drag) return;
		if (drag.frames.inside.size > 0)
			this.graph.apply({
				kind: "moveNodes",
				args: { from: Object.fromEntries(drag.frames.inside), offset: { x: 0, y: 0 } },
			});
		this.drag = null;
		this.loose = undefined;
		this.dropFrame = null;
	}

	/** Put nodes in the frames they're on (see `dropTargets`). */
	dropInFrames(
		nodeIds: readonly string[],
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- read only
		moving: ReadonlySet<string> = new Set(nodeIds),
	) {
		const frames = this.graph.frameAnalysis(this.document);
		const targets = dropTargets(this.document, frames, this.frameBoxes, nodeIds, moving);
		for (const [target, ids] of targets)
			this.graph.apply({ kind: "setNodesFrame", args: { nodeIds: ids, frameId: target } });
	}

	get pathLabels(): PathLabelWire[] {
		return this.graph.pathLabelsAt(this.path);
	}

	get active(): boolean {
		return this.graph.focusedArea === this.areaId;
	}

	activate() {
		if (this.active) return;
		this.graph.focusedArea = this.areaId;
		this.graph.setActiveArea(this.areaId);
		// The selection commands act on is this area's (it lives on the nodes).
		this.graph.selectedNodeIds = this.document.nodes.filter((n) => n.selected).map((n) => n.id);
	}

	get selectedNodeIds(): string[] {
		return this.document.nodes.filter((n) => n.selected).map((n) => n.id);
	}

	get selectedEdgeIds(): string[] {
		return this.document.edges.filter((e) => e.selected).map((e) => e.id);
	}

	get nodes(): GraphNode[] {
		return this.shownNodes;
	}

	set nodes(value: GraphNode[]) {
		for (const node of value) {
			if (node.measured?.width !== undefined) this.measuredByFlow.add(node.id);
		}
		this.nodesWritten++;
		// A frame is drawn at a box derived from what it holds, not where it was
		// saved: only a change from where it was drawn is a move.
		const placed = this.placedNodes;
		const stored = this.document.nodes;
		if (placed === stored) {
			this.graph.syncNodes(this.definitionRef, value);
			return;
		}
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local to this call, never read reactively
		const shift = new Map<string, { drawn: Point; stored: Point; by: Point }>();
		for (const [i, node] of placed.entries()) {
			const was = stored[i];
			if (was && node !== was) {
				shift.set(node.id, {
					drawn: node.position,
					stored: was.position,
					by: {
						x: node.position.x - was.position.x,
						y: node.position.y - was.position.y,
					},
				});
			}
		}
		this.graph.syncNodes(
			this.definitionRef,
			value.map((n) => {
				const moved = shift.get(n.id);
				if (!moved) return n;
				const { drawn, stored: was, by } = moved;
				// Taking the shift off an unmoved frame could leave it off by a rounding.
				const position =
					n.position.x === drawn.x && n.position.y === drawn.y
						? was
						: { x: n.position.x - by.x, y: n.position.y - by.y };
				return { ...n, position };
			}),
		);
	}

	get edges(): GraphEdge[] {
		return this.shownEdges;
	}

	set edges(value: GraphEdge[]) {
		this.graph.syncEdges(this.definitionRef, value);
	}

	enterGroup(groupNodeId: string) {
		this.activate();
		this.graph.apply({ kind: "enterGroup", args: { groupNodeId } });
	}

	exitGroup() {
		this.activate();
		this.graph.apply({ kind: "exitGroup" });
	}

	jumpToPath(path: string[]) {
		this.activate();
		this.graph.apply({ kind: "setAreaPath", args: { id: this.areaId, path } });
	}

	/** The camera the area left its document at, if any. */
	get viewport(): Viewport | undefined {
		return this.graph.graphArea(this.areaId)?.editor.viewport;
	}

	set viewport(viewport: Viewport | undefined) {
		const area = this.graph.graphArea(this.areaId);
		if (area)
			this.graph.apply({
				kind: "setAreaEditor",
				args: { id: this.areaId, editor: { ...area.editor, viewport } },
			});
	}
}

export const [getGraphView, setGraphView] = createContext<GraphView>();
