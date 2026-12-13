import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import {
	buildSite,
	createSite,
	devErrors,
	FIXTURES,
	LANGUAGES,
	lintErrors,
	MODES,
	packPlayer,
	typecheckSite,
} from "./consumer-site";

setDefaultTimeout(600_000);

/**
 * Each case is a site that imports the exports the way an app does: installed or inline, in
 * TypeScript or JavaScript, built and served by Vite, and type-checked and linted as the app is.
 */

let work = "";
let tarball = "";

beforeAll(async () => {
	work = await mkdtemp(join(tmpdir(), "export-consumer-"));
	tarball = await packPlayer(work);
});

afterAll(async () => {
	await rm(work, { recursive: true, force: true });
});

/** Runs `compute` the first time it is called, and returns that result to every later call. */
function once<T>(compute: () => Promise<T>): () => Promise<T> {
	let value: Promise<T> | undefined;
	return () => (value ??= compute());
}

const PROJECT_FILE = /(^|\/)project(-[\w-]+)?\.bin$/;

/** The image of the flow-zoom fixture: its path in the export, and the file Vite emits it as. */
const IMAGE = { path: "assets/current.png", emitted: /^assets\/current-\w+\.png$/ };

describe("a site consumes the exports", () => {
	for (const mode of MODES) {
		for (const language of LANGUAGES) {
			const label = `${mode} ${language}`;
			describe(label, () => {
				const site = once(() =>
					createSite(join(work, `${mode}-${language}`), mode, language, tarball),
				);
				const build = once(async () => buildSite(await site()));

				test(`${label}: vite build has no warnings or errors`, async () => {
					const report = await build();
					expect(report.errors).toEqual([]);
					expect(report.warnings).toEqual([]);
				});

				test(`${label}: the build emits or inlines each project, and one player wasm`, async () => {
					const { outputs, inlinedAssets } = await build();
					const emitted = outputs.filter((file) => PROJECT_FILE.test(file)).length;
					expect(emitted + inlinedAssets).toBe(FIXTURES.length);
					expect(outputs.filter((file) => file.endsWith(".wasm"))).toHaveLength(1);
				});

				test(`${label}: the build emits the image, and the element maps its path to that file`, async () => {
					const { root } = await site();
					const { outputs } = await build();
					const emitted = outputs.find((file) => IMAGE.emitted.test(file));
					expect(emitted).toBeDefined();
					const bundle = await Promise.all(
						outputs
							.filter((file) => file.endsWith(".js"))
							.map((file) => readFile(join(root, "dist", file), "utf8")),
					);
					const code = bundle.join("\n");
					expect(code).toContain(IMAGE.path);
					expect(code).toContain(emitted ?? "");
				});

				test(`${label}: vite dev resolves every module the elements import`, async () => {
					expect(await devErrors(await site())).toEqual([]);
				});

				test(`${label}: the site type-checks under strict SvelteKit options`, async () => {
					expect(await typecheckSite(await site())).toEqual([]);
				});

				test(`${label}: oxlint reports no errors over src`, async () => {
					expect(await lintErrors(await site())).toEqual([]);
				});
			});
		}
	}
});
