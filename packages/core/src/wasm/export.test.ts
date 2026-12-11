import { beforeAll, describe, expect, it, setDefaultTimeout, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { compileSvelte } from "../testing/svelte";
import { type Diagnostic, type SourceFile, typecheck } from "../testing/typecheck";
import { initCore } from "./init";
import { GraphModel } from "./model";
import type { GraphProject } from "./wire";

await initCore();

setDefaultTimeout(600_000);

const ROOT = join(import.meta.dir, "../../../..");
const FIXTURES = join(ROOT, "fixtures");

/**
 * A representative set: the props fixture (enums, vectors, compiled and unused props), the demo,
 * and GPU fixtures for loops, mips, simulation and texture sampling.
 */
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

/** The diagnostics of each fixture's exports, by fixture and language; a refused export has none. */
type Checked = { refused: boolean; diagnostics: Diagnostic[] };

describe("generated exports type-check", () => {
	const checked = new Map<string, Checked>();
	const names = fixtures().map((fixture) => fixture.name);

	const unattributed: string[] = [];

	beforeAll(async () => {
		const files: SourceFile[] = [];
		const written = new Map<string, string[]>();
		for (const { name, text } of fixtures()) {
			const model = new GraphModel(JSON.parse(text) as GraphProject);
			for (const language of ["typescript", "javascript"] as const) {
				const key = `${name}:${language}`;
				const suffix = language === "typescript" ? "ts" : "js";
				let result;
				try {
					result = model.exportProject({
						tag: tagOf(name, suffix),
						renderers: ["webgpu", "webgl2"],
						language,
						mode: "npm",
						svelte: false,
					});
				} catch {
					checked.set(key, { refused: true, diagnostics: [] });
					continue;
				}
				const dir = `${name}-${suffix}`;
				written.set(key, []);
				for (const file of result.files) {
					// Binary files (`project.bin`) aren't source: the check is of the element.
					if (typeof file.contents !== "string") continue;
					files.push({ path: `${dir}/${file.path}`, contents: file.contents });
					written.get(key)?.push(`${dir}/${file.path}`);
				}
			}
			model.dispose();
		}
		const diagnostics = await typecheck(files);
		const known = new Set(files.map((file) => file.path));
		for (const d of diagnostics) {
			if (!known.has(d.file)) unattributed.push(`${d.file}: ${d.message}`);
		}
		for (const [key, paths] of written) {
			checked.set(key, {
				refused: false,
				diagnostics: diagnostics.filter((d) => paths.includes(d.file)),
			});
		}
	});

	it("every diagnostic belongs to an export it was checked for", () => {
		expect(unattributed).toEqual([]);
	});

	it("exports every fixture in the set", () => {
		const exported = [...checked.values()].filter((c) => !c.refused).length;
		// Each fixture exports in TypeScript and JavaScript.
		expect(exported).toBe(2 * (REPRESENTATIVE.length + 1));
	});

	for (const name of names) {
		test(name, () => {
			for (const language of ["typescript", "javascript"]) {
				const result = checked.get(`${name}:${language}`);
				expect(result, `${name} ${language} was not checked`).toBeDefined();
				if (result?.refused) continue;
				expect(
					result?.diagnostics.map((d) => `${d.file}: ${d.message}`),
					language,
				).toEqual([]);
			}
		});
	}

	it("the typecheck helper reports a broken file", async () => {
		const found = await typecheck([
			{ path: "broken.ts", contents: 'export const x: number = "text";\n' },
		]);
		expect(found.length).toBeGreaterThan(0);
	});
});

describe("generated Svelte components compile", () => {
	for (const { name, text } of fixtures()) {
		for (const language of ["typescript", "javascript"] as const) {
			const suffix = language === "typescript" ? "ts" : "js";
			test(`${name} ${language}`, () => {
				const model = new GraphModel(JSON.parse(text) as GraphProject);
				const result = model.exportProject({
					tag: tagOf(name, suffix),
					renderers: ["webgpu", "webgl2"],
					language,
					mode: "npm",
					svelte: true,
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
