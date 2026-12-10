import type { GroupHandleDef } from "../types/descriptors";
import type { HydratedGraphDocument } from "../wasm/wire";

/** The side of a group's interface: its inputs, or its outputs. */
export type GroupSide = "input" | "output";

/** The side of a group's interface a boundary node shows, if it's one. */
export function sideOf(node: { type?: string } | undefined): GroupSide | undefined {
	if (node?.type === "group-input") return "input";
	if (node?.type === "group-output") return "output";
	return undefined;
}

/** A group's inputs or outputs. */
export function interfaceOf(
	doc: Pick<HydratedGraphDocument, "inputs" | "outputs"> | undefined,
	side: GroupSide,
): GroupHandleDef[] {
	return (side === "input" ? doc?.inputs : doc?.outputs) ?? [];
}
