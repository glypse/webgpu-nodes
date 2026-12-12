/**
 * Builds the inline export's player into `inline/`: one self-contained element per renderer set
 * and video support (`js/`), one declaration file per renderer set (`types/`), the wasm binaries
 * (`wasm/`), and `manifest.json`, which names them. Run `build` first: the declarations come from
 * its `dist/`.
 */
import { mkdir, rm } from "node:fs/promises";
import { join } from "node:path";

import type { BunPlugin } from "bun";
import { generateDtsBundle } from "dts-bundle-generator";

import { type InlineVariant, type RendererSet, variantKey } from "../src/inline-files";
import { copyWasm } from "./copy-wasm";
import { ELEMENT_ENTRIES, manifestOf, TIER_FILES } from "./manifest";

const player = join(import.meta.dir, "..");

/** Before the minified code, so a site's linters and `checkJs` skip vendored code. */
const BANNER = "/* eslint-disable */\n// @ts-nocheck\n";

const MEDIA = join(player, "src/media.ts");

/**
 * Replaces the video module of `media.ts` with one that throws, so a build without video has no
 * video code and no dynamic import left.
 */
function withoutVideo(): BunPlugin {
	return {
		name: "without-video",
		setup(build) {
			build.onResolve({ filter: /^\.\/video$/ }, (args) =>
				args.importer === MEDIA ? { path: "video", namespace: "no-video" } : undefined,
			);
			build.onLoad({ filter: /.*/, namespace: "no-video" }, () => ({
				contents: `throw new Error("This inline player was built without video support.");`,
				loader: "js",
			}));
		},
	};
}

/** The minified ESM element for `entry`, with or without its video module. */
async function buildElement(entry: string, video: boolean): Promise<string> {
	const result = await Bun.build({
		entrypoints: [join(player, entry)],
		target: "browser",
		format: "esm",
		minify: true,
		splitting: false,
		plugins: video ? [] : [withoutVideo()],
	});
	if (!result.success) throw new AggregateError(result.logs, `Building ${entry} failed`);
	const [output, ...rest] = result.outputs;
	if (!output || rest.length > 0) throw new Error(`Building ${entry} must give one output.`);
	return BANNER + (await output.text());
}

/** The self-contained declarations of `entry`'s exports, from the built `dist/` declarations. */
function declarationsOf(entry: string): string {
	const built = join(player, entry.replace(/^src\//, "dist/").replace(/\.ts$/, ".d.ts"));
	const [text] = generateDtsBundle(
		[
			{
				filePath: built,
				output: { noBanner: true, inlineDeclareExternals: true, sortNodes: true },
			},
		],
		{ preferredConfigPath: join(player, "tsconfig.build.json") },
	);
	if (text === undefined) throw new Error(`No declarations for ${built}.`);
	return `${text}\n`;
}

/** Builds the inline player into `out`, which is replaced. Returns its manifest. */
export async function buildInline(out: string) {
	await rm(out, { recursive: true, force: true });
	await mkdir(join(out, "js"), { recursive: true });
	await mkdir(join(out, "types"), { recursive: true });

	const variants: InlineVariant[] = [];
	for (const renderers of Object.keys(ELEMENT_ENTRIES) as RendererSet[]) {
		const entry = ELEMENT_ENTRIES[renderers];
		const types = `types/${renderers}.d.ts`;
		await Bun.write(join(out, types), declarationsOf(entry));
		for (const video of [false, true]) {
			const js = `js/${variantKey(renderers, video)}.js`;
			await Bun.write(join(out, js), await buildElement(entry, video));
			variants.push({ renderers, video, js, dts: types });
		}
	}

	const wasm = await copyWasm(join(player, "wasm"), join(out, "wasm"));
	for (const file of Object.values(TIER_FILES)) {
		if (!wasm.includes(file)) throw new Error(`The player has no binary ${file}.`);
	}

	const manifest = manifestOf(variants);
	await Bun.write(join(out, "manifest.json"), `${JSON.stringify(manifest, null, "\t")}\n`);
	return manifest;
}

if (import.meta.main) {
	const manifest = await buildInline(join(player, "inline"));
	console.log(
		`Built packages/player/inline: ${String(Object.keys(manifest.variants).length)} element variants, ${String(Object.keys(manifest.tiers).length)} wasm tiers`,
	);
}
