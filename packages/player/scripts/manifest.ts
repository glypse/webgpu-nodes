/**
 * The inline export's manifest: the element variants and the wasm tiers the build writes. Pure, so
 * the layout is tested without a build.
 */
import {
	type InlineManifest,
	type InlineVariant,
	type RendererSet,
	variantKey,
} from "../src/inline-files";

/** The entry module each renderer set builds from, relative to the package. */
export const ELEMENT_ENTRIES: Record<RendererSet, string> = {
	both: "src/element.ts",
	webgpu: "src/element-webgpu.ts",
	webgl2: "src/element-webgl2.ts",
};

/** The binary of each tier, as `copy-wasm` names them. */
export const TIER_FILES: Record<string, string> = {
	base: "player-core.wasm",
	compute: "player-core-compute.wasm",
	cpu: "player-core-cpu.wasm",
	"compute-cpu": "player-core-compute-cpu.wasm",
};

/** Builds the manifest of the variants written (`js` and `dts` already named) and the wasm tiers. */
export function manifestOf(variants: InlineVariant[]): InlineManifest {
	return {
		format: 2,
		variants: Object.fromEntries(
			variants.map((variant) => [variantKey(variant.renderers, variant.video), variant]),
		),
		tiers: Object.fromEntries(
			Object.entries(TIER_FILES).map(([tier, file]) => [tier, `wasm/${file}`]),
		),
	};
}
