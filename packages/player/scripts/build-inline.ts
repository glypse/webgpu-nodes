/**
 * Builds the inline export's player into `inline/`: `js/` holds the element and its chunks (the
 * mediabunny chunk apart, for projects with video), `wasm/` the player binaries, and
 * `manifest.json` says which files each kind of project needs.
 */
import { rm } from "node:fs/promises";
import { join } from "node:path";

import { copyWasm } from "./copy-wasm";
import { type Manifest, manifestOf } from "./manifest";

const player = join(import.meta.dir, "..");

/** Builds the inline player into `out`, which is replaced. Returns its manifest. */
export async function buildInline(out: string): Promise<Manifest> {
	await rm(out, { recursive: true, force: true });
	const js = join(out, "js");
	const result = await Bun.build({
		entrypoints: [join(player, "src/element.ts")],
		outdir: js,
		root: join(player, "src"),
		target: "browser",
		format: "esm",
		minify: true,
		splitting: true,
		metafile: true,
		naming: { entry: "[name].js", chunk: "chunk-[hash].js" },
	});
	if (!result.success) throw new AggregateError(result.logs, "Building the inline player failed");
	if (!result.metafile) throw new Error("Bun.build returned no metafile.");
	const entry = result.outputs.find((o) => o.kind === "entry-point");
	if (!entry) throw new Error("The build has no entry point.");
	const wasm = await copyWasm(join(player, "wasm"), join(out, "wasm"));
	const manifest = manifestOf(
		result.metafile,
		`./${entry.path.split("/").pop() ?? ""}`,
		"js",
		wasm.map((name) => `wasm/${name}`),
	);
	await Bun.write(join(out, "manifest.json"), `${JSON.stringify(manifest, null, "\t")}\n`);
	return manifest;
}

if (import.meta.main) {
	const manifest = await buildInline(join(player, "inline"));
	console.log(
		`Built packages/player/inline: entry ${manifest.entry}, ${String(manifest.files.length)} files, ${String(manifest.video.length)} video chunks`,
	);
}
