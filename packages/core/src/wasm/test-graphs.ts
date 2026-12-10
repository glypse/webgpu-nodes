import type { NodeData } from "../types/node-data";
import { ROOT_ID } from "./model";
import { standardLibrary } from "./static";
import type {
	GraphDocumentEdge,
	GraphDocumentNode,
	GraphProject,
	NodeType,
	StandardLibraryEntry,
} from "./wire";

export type TestNode = {
	id: string;
	type: NodeType;
	data?: NodeData;
	group?: GraphDocumentNode["group"];
	frame?: string;
};

/** `[source, sourceHandle, target, targetHandle]` */
export type TestEdge = [string, string, string, string];

export function edge([source, sourceHandle, target, targetHandle]: TestEdge): GraphDocumentEdge {
	return {
		id: `${source}.${sourceHandle}->${target}.${targetHandle}`,
		source,
		sourceHandle,
		target,
		targetHandle,
	};
}

/** Build a one-document project. A `frag-output` node with id "out" is always present. */
export function rootProject(nodes: TestNode[], edges: TestEdge[]): GraphProject {
	const docNodes: GraphDocumentNode[] = [
		{ id: "out", type: "frag-output", data: {}, position: { x: 0, y: 0 } },
		...nodes.map((n, i): GraphDocumentNode => ({
			id: n.id,
			type: n.type,
			data: n.data ?? {},
			position: { x: i * 200, y: 0 },
			...(n.group ? { group: n.group } : {}),
			...(n.frame ? { frame: n.frame } : {}),
		})),
	];
	return { definitions: { [ROOT_ID]: { nodes: docNodes, edges: edges.map(edge) } } };
}

/** The latest version of a standard-library entry. */
export function libraryEntry(id: string): StandardLibraryEntry {
	const entry = standardLibrary.find((e) => e.id === id);
	if (!entry) throw new Error(`no standard-library entry "${id}"`);
	return entry;
}

/** The id of the handle labelled `label` on a standard-library entry's group input or output. */
export function libraryHandle(
	entry: StandardLibraryEntry,
	boundary: "group-input" | "group-output",
	label: string,
): string {
	const handles = boundary === "group-input" ? entry.definition.inputs : entry.definition.outputs;
	const handle = handles?.find((h) => h.label === label);
	if (!handle) throw new Error(`no ${boundary} handle "${label}" in "${entry.id}"`);
	return handle.id;
}

/** The WGSL variable of the only node of `type` in a standard-library entry. */
export function libraryVar(entry: StandardLibraryEntry, type: string): string {
	const nodes = entry.definition.nodes.filter((n) => n.type === type);
	if (nodes.length !== 1 || !nodes[0]) throw new Error(`no single "${type}" in "${entry.id}"`);
	return `v_${nodes[0].id.replace(/[^A-Za-z0-9_]/g, "_")}`;
}
