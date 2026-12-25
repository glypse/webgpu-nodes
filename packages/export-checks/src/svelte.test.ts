import { describe, expect, setDefaultTimeout, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";

import { compileSvelte } from "./svelte";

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

/** A tag per fixture and language, unique across the check: `fx-gpu-feature-output-f32-ts`. */
function tagOf(name: string, language: string): string {
	const slug = name
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-|-$/g, "");
	return `fx-${slug}-${language}`;
}

describe("generated Svelte components compile", () => {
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
					framework: "svelte",
				});
				model.dispose();
				const component = result.files.find((file) => file.path.endsWith(".svelte"));
				expect(component, "the export writes a component").toBeDefined();
				if (!component || typeof component.contents !== "string") return;
				const report = compileSvelte({
					path: component.path,
					contents: component.contents,
				});
				expect(report.errors).toEqual([]);
				expect(report.warnings).toEqual([]);
			});
		}
	}
});
