import {
	type GraphEdge,
	type GraphNode,
	type GroupHandleDef,
	type HydratedGraphDocument,
	type InputValue,
	type TypeVariable,
	type Viewport,
} from "$core";

/**
 * Reactive document holding a subgraph's nodes, edges, and metadata: what
 * the editor's `GraphManager` hydrates documents into.
 *
 * **Why a class?** Svelte never proxies class instances, so individual node
 * properties (position, data, etc.) are plain JS objects — no deep-reactivity
 * overhead when SvelteFlow iterates over them.
 *
 * **Why `$state.raw` for nodes/edges?** SvelteFlow iterates these arrays
 * thousands of times per frame. `$state.raw` avoids the per-element proxy
 * cost of `$state` while still triggering reactivity when the array reference
 * is reassigned (e.g. `doc.nodes = [...doc.nodes, newNode]`), which is the
 * only way the model changes them.
 *
 * **Why `$state` for label/locked/viewport?** These change infrequently and
 * the UI needs granular reactivity (e.g. showing a lock icon).
 * `typeVariables` and a group's interface (`inputs`, `outputs`, `defaults`)
 * are `$state.raw` like the arrays: the model only replaces them.
 *
 * **Indexed Maps** (`nodesById`, `edgesBySource`, `edgesByTarget`) are plain
 * Maps rebuilt by the model (`indexDocument`) after every array reassignment,
 * giving O(1) lookups for node/edge queries. They're `$state.raw` too, so a
 * query reading a node's data or links through them (rather than through
 * the arrays) still reruns when it changes.
 */
export class ReactiveGraphDocument implements HydratedGraphDocument {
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
	source = $state<string | undefined>(undefined);

	/**
	 * `content`'s fields become the initial state. They are set here rather than
	 * after construction, so a document can be copied in while a derived reads it.
	 */
	constructor(content?: HydratedGraphDocument) {
		this.nodes = $state.raw<GraphNode[]>(content?.nodes ?? []);
		this.edges = $state.raw<GraphEdge[]>(content?.edges ?? []);
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- plain Map, rebuilt on mutation
		this.nodesById = $state.raw(content?.nodesById ?? new Map<string, GraphNode>());
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- plain Map, rebuilt on mutation
		this.edgesBySource = $state.raw(content?.edgesBySource ?? new Map<string, GraphEdge[]>());
		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- plain Map, rebuilt on mutation
		this.edgesByTarget = $state.raw(content?.edgesByTarget ?? new Map<string, GraphEdge[]>());

		this.label = $state<string | undefined>(content?.label);
		this.locked = $state<boolean>(content?.locked ?? false);
		this.viewport = $state<Viewport | undefined>(content?.viewport);
		this.typeVariables = $state.raw<TypeVariable[]>(content?.typeVariables ?? []);
		this.inputs = $state.raw<GroupHandleDef[]>(content?.inputs ?? []);
		this.outputs = $state.raw<GroupHandleDef[]>(content?.outputs ?? []);
		this.defaults = $state.raw<Record<string, InputValue>>(content?.defaults ?? {});
	}
}
