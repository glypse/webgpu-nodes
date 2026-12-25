import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";
import { loadProject } from "$player";

const ROOT = join(import.meta.dir, "../../..");

/**
 * A page whose CSP blocks `fetch` of `data:` URLs must still load an export whose files a bundler
 * inlined as `data:` URLs: the project file and the player binary are decoded, not fetched.
 */
test("an export whose project file and player binary are data: URLs loads without fetching them", async () => {
	const project = JSON.parse(
		await readFile(join(ROOT, "fixtures/gpu/flow-zoom/project.json"), "utf8"),
	) as GraphProject;
	const model = new GraphModel(project);
	const exported = await model.exportProject({
		tag: "data-url-check",
		renderers: ["webgpu"],
		language: "typescript",
		mode: "npm",
		framework: null,
	});
	model.dispose();
	const contents = exported.files.find((f) => f.path === "project.bin")?.contents;
	if (!(contents instanceof Uint8Array)) throw new Error("the export has no project.bin");
	const wasm = await readFile(join(ROOT, "packages/player/wasm/player-core.wasm"));

	const projectUrl = `data:application/octet-stream;base64,${Buffer.from(contents).toString("base64")}`;
	const wasmUrl = `data:application/wasm;base64,${Buffer.from(wasm).toString("base64")}`;
	const realFetch = globalThis.fetch;
	const requested: string[] = [];
	globalThis.fetch = Object.assign(
		(input: string | URL | Request) => {
			const url =
				typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
			requested.push(url);
			if (url.startsWith("data:"))
				return Promise.reject(new TypeError("data: URLs can't be fetched"));
			return realFetch(input);
		},
		{ preconnect: () => undefined },
	);
	try {
		const loaded = await loadProject(projectUrl, wasmUrl);
		expect(loaded.meta.renderers).toEqual(["webgpu"]);
		loaded.core.destroy();
	} finally {
		globalThis.fetch = realFetch;
	}
	expect(requested.filter((url) => url.startsWith("data:"))).toEqual([]);
});
