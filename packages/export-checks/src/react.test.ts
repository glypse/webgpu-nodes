import { describe, expect, setDefaultTimeout, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";
import ts from "typescript";

import { compileReact } from "./react";
import { installedVersion } from "./versions";

setDefaultTimeout(600_000);

const ROOT = join(import.meta.dir, "../../..");
const FIXTURES = join(ROOT, "fixtures");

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

/** A tag per fixture and language, unique across the check: `fx-gpu-feature-output-ts`. */
function tagOf(name: string, language: string): string {
	const slug = name
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-|-$/g, "");
	return `fx-${slug}-${language}`;
}

describe("the TypeScript that checks the React wrapper is this package's", () => {
	test("the bundled typescript is the pinned 6.0.3", () => {
		expect(ts.version).toBe("6.0.3");
		expect(installedVersion("typescript", import.meta.dir)).toBe(ts.version);
	});
});

describe("generated React components type-check and transform", () => {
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
					framework: "react",
				});
				model.dispose();
				const component = result.files.find((file) => /\.(tsx|jsx)$/.test(file.path));
				expect(component, "the export writes a component").toBeDefined();
				if (!component || typeof component.contents !== "string") return;
				// The element's module is a side-effect import here: an empty module stands for it, as
				// the check is of the wrapper alone (the element imports the player package).
				const element = `${tagOf(name, suffix)}.ts`;
				const report = compileReact(
					{ path: component.path, contents: component.contents },
					[{ path: element, contents: "export {};\n" }],
				);
				expect(report.errors).toEqual([]);
				expect(report.output).toContain("react/jsx-runtime");
			});
		}
	}
});
