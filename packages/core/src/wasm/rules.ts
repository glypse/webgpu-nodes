// Rules of the graph's data, asked one value at a time: the core decides them,
// the editors show the answers.

import type {
	EnumVariant,
	GroupHandleDef,
	HandleDef,
	HandleType,
	InputOwner,
	NodeData,
	NodeInputDef,
	NodeSetting,
	TypeBindings,
	TypeVariable,
	WgslType,
	ZoneItem,
} from "../types";
import { core } from "./init";
import type { TextureFormat } from "./plan";
import type { GraphNode, ZoneKind } from "./wire";

// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters -- the caller names the type the core writes
const parse = <T>(text: string): T => JSON.parse(text) as T;

export function isZoneNodeType(nodeType: string | undefined): boolean {
	return nodeType !== undefined && core().isZoneNodeType(nodeType);
}

export function zoneKindOf(nodeType: string | undefined): ZoneKind | undefined {
	if (nodeType === undefined) return undefined;
	return core().zoneKindOf(nodeType) as ZoneKind | undefined;
}

export function keepsTextures(kind: ZoneKind | undefined): boolean {
	return core().keepsTextures(kind);
}

/** Whether a zone's items have a format and a size: a texture's, kept or written. */
export function hasTextureItems(kind: ZoneKind | undefined): boolean {
	return core().hasTextureItems(kind);
}

export function zoneItems(outputNode: GraphNode | undefined): ZoneItem[] {
	return parse(core().zoneItems(JSON.stringify(outputNode ?? null)));
}

export function zoneMaxIterations(inputNode: GraphNode): number {
	return core().zoneMaxIterations(JSON.stringify(inputNode));
}

export function isInferredItem(item: ZoneItem): boolean {
	return core().isInferredItem(JSON.stringify(item));
}

export function nextVariantValue(variants: readonly EnumVariant[]): number {
	return core().nextVariantValue(JSON.stringify(variants));
}

export function offeredFor(variant: EnumVariant, type: WgslType | undefined): boolean {
	return core().offeredFor(JSON.stringify(variant), type);
}

export function ownerExists(
	handles: readonly GroupHandleDef[],
	owner: InputOwner | undefined,
): boolean {
	return core().ownerExists(JSON.stringify(handles), JSON.stringify(owner ?? null));
}

export function variantTypes(handle: GroupHandleDef, variable: TypeVariable): WgslType[] {
	return parse(core().variantTypes(JSON.stringify(handle), JSON.stringify(variable)));
}

/**
 * The type a socket has with a group node's bindings, or undefined when it's
 * inferred: a socket without a saved type is inferred.
 */
export function boundType(
	type: HandleType | undefined,
	variables: readonly TypeVariable[],
	bindings: TypeBindings,
): WgslType | undefined {
	if (type === undefined) return undefined;
	return core().boundType(
		JSON.stringify(type),
		JSON.stringify(variables),
		JSON.stringify(bindings),
	) as WgslType | undefined;
}

/** The input a group's input handle gives its group nodes. */
export function groupInputDef(
	handle: GroupHandleDef,
	variables: readonly TypeVariable[],
): NodeInputDef {
	return parse(core().groupInputDef(JSON.stringify(handle), JSON.stringify(variables)));
}

/**
 * A Custom WGSL node's sockets, saved as handles (`type` omitted for none).
 * Not the generated type: that one shows the Rust field names.
 */
export type CustomSockets = { inputs: HandleDef[]; outputs: HandleDef[] };

/** A Custom WGSL node's sockets: its inputs, or its outputs. */
export type SocketSide = keyof CustomSockets;

export function canCompile(handle: GroupHandleDef): boolean {
	return core().canCompile(JSON.stringify(handle));
}

export function indexSwitchCases(data: NodeData): number {
	return core().indexSwitchCases(JSON.stringify(data));
}

export function customSockets(data: NodeData): CustomSockets {
	return parse(core().customSockets(JSON.stringify(data)));
}

export function mipsProblem(data: NodeData): string | undefined {
	return core().mipsProblem(JSON.stringify(data)) ?? undefined;
}

export function renderItemFormat(item: ZoneItem): TextureFormat {
	return core().renderItemFormat(JSON.stringify(item)) as TextureFormat;
}

export function renderItemType(item: ZoneItem): WgslType {
	return core().renderItemType(JSON.stringify(item)) as WgslType;
}

/** Whether a node's links out are drawn as tags: a reroute that hides them. */
export function hidesLinks(node: GraphNode | undefined): boolean {
	return core().hidesLinks(JSON.stringify(node ?? null));
}

/** An enum setting's value: the node's own when it's one of the options, else the first option. */
export function settingValue(data: NodeData, setting: NodeSetting): string {
	return core().settingValue(
		JSON.stringify(data),
		JSON.stringify({ key: setting.key, options: setting.options }),
	);
}
