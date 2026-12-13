import { describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { core, initCore } from "../wasm/init";
import { GraphModel } from "../wasm/model";
import { defaultScene } from "../wasm/static";
import type { GroupDefinition, LibraryListing } from "./index";

await initCore();

/**
 * The plan's acceptance test: every standard library group is written as
 * TypeScript from its Rust definition, run through the facade, and must come
 * back as the library's entry. Node positions are the only thing normalised
 * (the facade lays nothing out).
 */

const library = JSON.parse(core().standardLibrary()) as LibraryListing[];
const model = new GraphModel(structuredClone(defaultScene));
const goldens = new URL("../../../../fixtures/group-ts/", import.meta.url);
const facade = new URL("../index.ts", import.meta.url).pathname;
const scratch = mkdtempSync(join(tmpdir(), "group-ts-"));

/** The golden files: three representative groups, kept for review. */
const GOLDEN = new Set(["std-component-sum", "std-color", "std-optical-flow"]);

function normalise(entry: {
	label: string;
	aliases?: readonly string[];
	category: string;
	section?: readonly string[];
	searchSection?: string | null;
	widget?: unknown;
	dependencies: readonly string[];
	definition: { nodes: { position?: unknown }[] };
}): unknown {
	return {
		label: entry.label,
		aliases: entry.aliases ?? [],
		category: entry.category,
		section: entry.section ?? [],
		searchSection: entry.searchSection ?? null,
		widget: entry.widget ?? null,
		dependencies: entry.dependencies,
		definition: {
			...entry.definition,
			nodes: entry.definition.nodes.map((node) => ({ ...node, position: { x: 0, y: 0 } })),
		},
	};
}

/** Source without its layout: whitespace and trailing commas dropped. */
function code(source: string): string {
	return source.replace(/\s+/g, "").replace(/,(?=[)\]}])/g, "");
}

function definitionIn(module: Record<string, unknown>, ref: string): GroupDefinition {
	for (const value of Object.values(module)) {
		if (typeof value === "object" && value !== null && "entry" in value) {
			const definition = value as GroupDefinition;
			if (definition.entry.id === ref) return definition;
		}
	}
	throw new Error(`The source defines no group ${ref}.`);
}

describe("standard library groups written as TypeScript", () => {
	let equal = 0;
	const failed: string[] = [];

	for (const entry of library) {
		test(entry.id, async () => {
			const source = model
				.groupAsTypeScript(entry.ref)
				.replaceAll('from "$core"', `from ${JSON.stringify(facade)}`);
			const golden = new URL(`${entry.id}.ts`, goldens);
			if (GOLDEN.has(entry.id)) {
				if (process.env.UPDATE_GOLDENS) {
					mkdirSync(goldens, { recursive: true });
					writeFileSync(
						golden,
						source.replaceAll(`from ${JSON.stringify(facade)}`, 'from "$core"'),
					);
				} else if (existsSync(golden)) {
					// The formatter lays the golden out; what must match is the code.
					expect(code(readFileSync(golden, "utf8"))).toBe(
						code(source.replaceAll(`from ${JSON.stringify(facade)}`, 'from "$core"')),
					);
				}
			}
			const file = join(scratch, `${entry.id}.ts`);
			writeFileSync(file, source);
			let rebuilt: GroupDefinition;
			try {
				rebuilt = definitionIn((await import(file)) as Record<string, unknown>, entry.ref);
			} catch (error) {
				failed.push(entry.id);
				throw error;
			}
			expect(normalise(rebuilt.entry as never)).toEqual(normalise(entry as never));
			equal += 1;
		});
	}

	test("every group round-trips", () => {
		expect(failed).toEqual([]);
		console.log(`${String(equal)} of ${String(library.length)} groups round-trip equal`);
		rmSync(scratch, { recursive: true, force: true });
	});
});
