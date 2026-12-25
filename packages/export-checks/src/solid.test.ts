import { afterAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { readFileSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";
import ts from "typescript";

import { compileSolid, typeCheckSolid } from "./solid";

setDefaultTimeout(600_000);

const ROOT = join(import.meta.dir, "../../..");
const FIXTURES = join(ROOT, "fixtures");
const PACKAGE = join(import.meta.dir, "..");

/** The same representative set the core's export tests check, in each language. */
const REPRESENTATIVE = [
	"props/root-interface",
	"gpu/loop-texture-0",
	"gpu/loop-value-0",
	"gpu/mip-768-level-3",
	"gpu/feature-sim-accumulate",
	"gpu/feature-sample-linear-clamp",
];

function fixtures(): { name: string; text: string }[] {
	const found = REPRESENTATIVE.map((path) => ({
		name: path.replace("/", "-"),
		text: readFileSync(join(FIXTURES, path, "project.json"), "utf8"),
	}));
	found.push({
		name: "perf-demo",
		text: readFileSync(join(FIXTURES, "perf/demo.json"), "utf8"),
	});
	return found;
}

/** A tag per fixture and language, unique across the check: `fx-gpu-feature-output-f32-ts`. */
function tagOf(name: string, language: string): string {
	const slug = name
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-|-$/g, "");
	return `fx-${slug}-${language}`;
}

/**
 * Scratch directories are made inside this package, so `solid-js` and `@solidjs/web`
 * resolve to the pinned versions, and removed when the tests are done.
 */
const scratch: string[] = [];
afterAll(async () => {
	await Promise.all(scratch.map((dir) => rm(dir, { recursive: true, force: true })));
});

describe("the TypeScript the checks use is the one this package pins", () => {
	test("typescript 6.0", () => {
		expect(ts.version.startsWith("6.0.")).toBe(true);
	});
});

describe("generated Solid components compile and type-check", () => {
	for (const { name, text } of fixtures()) {
		for (const language of ["typescript", "javascript"] as const) {
			const suffix = language === "typescript" ? "ts" : "js";
			test(`${name} ${language}`, async () => {
				const model = new GraphModel(JSON.parse(text) as GraphProject);
				const result = await model.exportProject({
					tag: tagOf(name, suffix),
					renderers: ["webgpu", "webgl2"],
					language,
					mode: "npm",
					framework: "solid",
				});
				model.dispose();
				const wrapper = result.files.find(
					(file) =>
						typeof file.contents === "string" &&
						file.path.endsWith(language === "typescript" ? ".tsx" : ".jsx"),
				);
				expect(wrapper, "the export writes a Solid component").toBeDefined();
				if (!wrapper || typeof wrapper.contents !== "string") return;

				const report = compileSolid({ path: wrapper.path, contents: wrapper.contents });
				expect(report.errors).toEqual([]);
				expect(report.warnings).toEqual([]);

				// The element module is beside the wrapper, so its import resolves. Only the
				// wrapper's own errors count: the element imports the player's package.
				// Inside the package for its `node_modules`, and in a folder git ignores, so that lint
				// and Nx's hashing skip files that only exist while the tests run.
				const scratchRoot = join(PACKAGE, "tmp");
				await mkdir(scratchRoot, { recursive: true });
				const dir = await mkdtemp(join(scratchRoot, "solid-check-"));
				scratch.push(dir);
				for (const file of result.files) {
					if (typeof file.contents === "string")
						await writeFile(join(dir, file.path), file.contents);
				}
				// A JavaScript export has no types of its own, so the JSX type of its tag is declared
				// beside it here, as a consumer's declaration would be. The TypeScript export writes its own.
				const ambient: string[] = [];
				if (language === "javascript") {
					const declarations = join(dir, "jsx-intrinsics.d.ts");
					await writeFile(
						declarations,
						`declare module "@solidjs/web/jsx-runtime" {
	namespace JSX {
		interface IntrinsicElements {
			"${tagOf(name, suffix)}": { [name: string]: unknown } & JSX.HTMLAttributes<HTMLElement & { play(): void; pause(): void; seek(t: number): void }>;
		}
	}
}
export {};
`,
					);
					ambient.push(declarations);
				}
				const errors = typeCheckSolid(
					join(dir, wrapper.path),
					language === "javascript",
					ambient,
				);
				expect(errors).toEqual([]);
			});
		}
	}
});
