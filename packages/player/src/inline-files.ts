/**
 * The files of the inline player an export carries, from the bundle `player:build-inline` writes
 * into `inline/`. Shared by the editor's export, the export checks and the export UI tests, so all
 * of them put the same files beside an export.
 */
import type { RendererKind } from "./exported";

/** The renderers an inline element draws with: one of them, or both. */
export type RendererSet = "webgpu" | "webgl2" | "both";

/** One inline element, with its files relative to `inline/`. Its video and no-video builds share `dts`. */
export type InlineVariant = { renderers: RendererSet; video: boolean; js: string; dts: string };

/** `inline/manifest.json`: every element variant, and each wasm tier's binary by tier name. */
export type InlineManifest = {
	format: 2;
	variants: Record<string, InlineVariant>;
	tiers: Record<string, string>;
};

/** What an inline export needs of the player: its tier's binary file, whether it has video, and its renderers. */
export type InlinePlayerNeeds = {
	wasm: string;
	video: boolean;
	renderers: readonly RendererKind[];
};

/** A file of the inline player (`from`, relative to `inline/`) and where the export puts it (`to`). */
export type InlineFile = { from: string; to: string };

/** The renderer set an element built for `renderers` has. */
export function rendererSetOf(renderers: readonly RendererKind[]): RendererSet {
	const set = new Set(renderers);
	if (set.has("webgpu") && set.has("webgl2")) return "both";
	if (set.has("webgpu")) return "webgpu";
	if (set.has("webgl2")) return "webgl2";
	throw new Error("An inline export names no renderer.");
}

/** The key of a variant in the manifest. */
export function variantKey(renderers: RendererSet, video: boolean): string {
	return video ? `${renderers}-video` : renderers;
}

/**
 * The files an inline export of `player` carries, as `from` in `inline/` and `to` in the export
 * (under `player/`, where the element imports them): the element and its declarations, and the
 * one wasm binary of its tier.
 */
export function inlinePlayerFiles(
	manifest: InlineManifest,
	player: InlinePlayerNeeds,
): InlineFile[] {
	const key = variantKey(rendererSetOf(player.renderers), player.video);
	const variant = manifest.variants[key];
	if (!variant) throw new Error(`The inline player has no ${key} variant.`);
	const wasm = Object.values(manifest.tiers).find((path) => path === `wasm/${player.wasm}`);
	if (!wasm) throw new Error(`The inline player has no binary ${player.wasm}.`);
	return [
		{ from: variant.js, to: "player/js/element.js" },
		{ from: variant.dts, to: "player/js/element.d.ts" },
		{ from: wasm, to: `player/${wasm}` },
	];
}
