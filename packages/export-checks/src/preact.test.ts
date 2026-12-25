import { describe, expect, setDefaultTimeout, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";
import ts from "typescript";

import { checkPreact, transpilePreact } from "./preact";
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

/** A tag per fixture and language, unique across the check: `fx-gpu-feature-output-f32-ts`. */
function tagOf(name: string, language: string): string {
	const slug = name
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-|-$/g, "");
	return `fx-${slug}-${language}`;
}

describe("the Preact wrapper's TypeScript and tested versions", () => {
	test("preact is the tested 11.3.0, and the checker's typescript is this package's", () => {
		expect(installedVersion("preact", import.meta.dir)).toBe("11.3.0");
		expect(ts.version).toBe(installedVersion("typescript", import.meta.dir));
	});
});

describe("generated Preact components type-check and compile", () => {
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
					framework: "preact",
				});
				model.dispose();
				const wrapper = result.files.find((file) => /\.(tsx|jsx)$/.test(file.path));
				expect(wrapper, "the export writes a wrapper").toBeDefined();
				if (!wrapper || typeof wrapper.contents !== "string") return;
				const element = {
					path: `${tag}.${suffix}`,
					contents: "export {};\n",
				};
				const report = checkPreact(
					{ path: wrapper.path, contents: wrapper.contents },
					element,
				);
				expect(report.errors).toEqual([]);
				const js = transpilePreact({ path: wrapper.path, contents: wrapper.contents });
				expect(js).toMatch(/jsx\w*\(/);
				expect(js).not.toMatch(/<root-interface|<Tag/);
			});
		}
	}
});
