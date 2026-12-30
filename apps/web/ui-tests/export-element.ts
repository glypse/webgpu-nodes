/**
 * An exported project as an element for a UI test page: the element module bundled with the
 * player's sources, and the export's files. The page serves the script, the project file
 * (`files.get("project.bin")`) and `/player-core.wasm`.
 */
import { join } from "node:path";

import { type Export, GraphModel, type GraphProject } from "$core";

const ROOT = join(import.meta.dir, "../../..");
const PLAYER = join(ROOT, "packages/player/src");
export const PLAYER_WASM = join(ROOT, "packages/core/player-wasm/player-core.wasm");

/**
 * Refuses an export that tracks a body, hands, a face or a video's points: the points are the
 * editor's analysis, which a helper without the editor's preview can't make. The component would
 * otherwise be written without them.
 */
export function refuseTracking(exported: Pick<Export, "tracking">): void {
	if (exported.tracking !== null) {
		throw new Error(
			"This export tracks something: its points come from the editor's analysis, which this helper can't make.",
		);
	}
}

/** Exports `project` as an element `tag`, and bundles its module with the player's sources. */
export async function exportProjectElement(
	project: GraphProject,
	tag: string,
	dir: string,
	renderers: ("webgpu" | "webgl2")[] = ["webgl2"],
	touch?: "scroll" | "draw",
) {
	const model = new GraphModel(project);
	const exported = await model.exportProject({
		tag,
		renderers,
		language: "typescript",
		mode: "npm",
		framework: null,
		touch,
	});
	refuseTracking(exported);
	model.dispose();
	const files = new Map<string, Uint8Array | string>();
	for (const file of exported.files) {
		files.set(file.path, file.contents);
	}
	const element = exported.files.find((file) => typeof file.contents === "string");
	if (!element) throw new Error(`the export of ${tag} has no element module`);
	const base = join(dir, tag);
	await Bun.write(join(base, "player-core-base.ts"), 'export default "/player-core.wasm";\n');
	await Bun.write(join(base, element.path), element.contents);
	const bundle = await Bun.build({
		entrypoints: [join(base, element.path)],
		target: "browser",
		format: "esm",
		plugins: [
			{
				name: "player-sources",
				setup(build) {
					build.onResolve({ filter: /^\$player\/element\/webgl2$/ }, () => ({
						path: join(PLAYER, "element-webgl2.ts"),
					}));
					build.onResolve({ filter: /^\$player\/element\/webgpu$/ }, () => ({
						path: join(PLAYER, "element-webgpu.ts"),
					}));
					build.onResolve({ filter: /^\$player\/element$/ }, () => ({
						path: join(PLAYER, "element.ts"),
					}));
					build.onResolve({ filter: /^\$player\/wasm\/base$/ }, () => ({
						path: join(base, "player-core-base.ts"),
					}));
				},
			},
		],
	});
	const [output] = bundle.outputs;
	if (!bundle.success || !output) {
		throw new Error(
			`bundling ${tag} failed: ${bundle.logs.map((log) => log.message).join("\n")}`,
		);
	}
	return { files, script: await output.text() };
}
