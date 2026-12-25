import { describe, expect, setDefaultTimeout, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";

import { checkVue } from "./vue";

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

describe("generated Vue components type-check", () => {
	for (const { name, text } of fixtures()) {
		for (const language of ["typescript", "javascript"] as const) {
			const suffix = language === "typescript" ? "ts" : "js";
			test(`${name} ${language}`, async () => {
				const tag = tagOf(name, suffix);
				const model = new GraphModel(JSON.parse(text) as GraphProject);
				const result = await model.exportProject({
					tag,
					renderers: ["webgpu", "webgl2"],
					language,
					mode: "npm",
					framework: "vue",
				});
				model.dispose();
				const wrapper = result.files.find(
					(file) => typeof file.contents === "string" && file.path !== `${tag}.${suffix}`,
				);
				expect(wrapper, "the export writes a component").toBeDefined();
				if (!wrapper || typeof wrapper.contents !== "string") return;
				// The wrapper imports `./<tag>.js`, which resolves to this stub's `.ts` file.
				const element = `${tag}.ts`;
				const errors = checkVue(
					{ path: wrapper.path, contents: wrapper.contents },
					{ path: element, contents: "export {};\n" },
				);
				expect(errors).toEqual([]);
			});
		}
	}
});
