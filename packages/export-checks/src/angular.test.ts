import { describe, expect, setDefaultTimeout, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";
import ts from "typescript";

import { compileAngular, type SourceFile } from "./angular";

setDefaultTimeout(600_000);

const ROOT = join(import.meta.dir, "../../..");
const FIXTURES = join(ROOT, "fixtures");
/** Where the generated files are placed, virtually: they resolve the packages from this package. */
const DIR = join(import.meta.dir, "../angular-check");

/** The same representative set the core's export tests check. */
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

/** A tag per fixture, unique across the check: `fx-gpu-feature-output`. */
function tagOf(name: string): string {
	const slug = name
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-|-$/g, "");
	return `fx-${slug}`;
}

test("the Angular compiler runs on TypeScript 6.0", () => {
	expect(ts.version).toMatch(/^6\.0\.\d+$/);
});

describe("generated Angular components compile ahead of time", () => {
	for (const { name, text } of fixtures()) {
		test(name, async () => {
			const model = new GraphModel(JSON.parse(text) as GraphProject);
			const result = await model.exportProject({
				tag: tagOf(name),
				renderers: ["webgpu", "webgl2"],
				language: "typescript",
				mode: "npm",
				framework: "angular",
			});
			model.dispose();
			const files: SourceFile[] = result.files.flatMap((file) =>
				typeof file.contents === "string"
					? [{ path: join(DIR, file.path), contents: file.contents }]
					: [],
			);
			const wrapper = files.find((file) => file.path.endsWith(".component.ts"));
			expect(wrapper, "the export writes a component").toBeDefined();
			if (!wrapper) return;
			const report = compileAngular([wrapper.path], files);
			expect(report.diagnostics).toEqual([]);
			const js = report.emitted.get(wrapper.path.replace(/\.ts$/, ".js"));
			expect(js, "the compiler emits the component").toBeDefined();
			expect(js).toContain("ɵɵdefineComponent");
		});
	}
});
