/**
 * Makes the built package's types self-contained. `tsc` leaves `from "$core"` in `dist/**\/*.d.ts`,
 * and `$core` is a private workspace package, so a published package can't resolve it. This copies
 * the `$core` declarations those files name into `dist/core-types/`, points the imports at them, and
 * writes an index that re-exports them. Types only: nothing here touches the JS.
 *
 * The declarations come from one TypeScript program over the core's sources, so inferred types are
 * exact; a generated type and a hand-written one (`wasm/plan.ts`, `types/descriptors.ts`, ...) are
 * emitted alike. The files copied are those the emitted declarations import, so a value import that
 * only a body used is not followed.
 */
import { existsSync, readFileSync } from "node:fs";
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { dirname, join, relative, resolve, sep } from "node:path";

import ts from "typescript";

const player = join(import.meta.dir, "..");
const dist = join(player, "dist");
const outDir = join(dist, "core-types");
const coreSrc = resolve(player, "../core/src");
const coreIndex = join(coreSrc, "index.ts");

/** A file to write: its declarations, at `dest` under `outDir`. */
type Entry = { dest: string; text: string };

/** Where a copied file comes from: its source (a `.ts` of the core, or a `.d.ts` beside its glue). */
type Source = { src: string; dest: string };

/** The names in an import or export's braces, with `type` modifiers dropped. */
function parseSpecifiers(list: string): string[] {
	return list
		.split(",")
		.map((part) => part.trim().replace(/^type\s+/, ""))
		.filter((part) => part !== "");
}

/** The `$core` names the built declarations import or re-export, found in `dist`. */
async function namesFromDist(): Promise<Set<string>> {
	const names = new Set<string>();
	const braces = /(?:import|export)\s+(?:type\s+)?\{([^}]*)\}\s*from\s*["']\$core["']/g;
	const dynamic = /import\(\s*["']\$core["']\s*\)\.(\w+)/g;
	for await (const path of new Bun.Glob("**/*.d.ts").scan({ cwd: dist, absolute: true })) {
		if (path.startsWith(`${outDir}${sep}`)) continue;
		const text = await Bun.file(path).text();
		for (const match of text.matchAll(braces)) {
			for (const name of parseSpecifiers(match[1] ?? "")) names.add(name);
		}
		for (const match of text.matchAll(dynamic)) names.add(match[1] ?? "");
	}
	return names;
}

/** The core source each name of the core's index comes from, as the index's specifier. */
async function indexSpecifiers(): Promise<Map<string, string>> {
	const text = await readFile(coreIndex, "utf8");
	const specs = new Map<string, string>();
	const reexport = /export\s+(?:type\s+)?\{([^}]*)\}\s*from\s*"(\.[^"]+)";/g;
	for (const match of text.matchAll(reexport)) {
		for (const name of parseSpecifiers(match[1] ?? "")) {
			if (name.includes(" as "))
				throw new Error(`Aliased re-export in the core index: ${name}`);
			specs.set(name, match[2] ?? "");
		}
	}
	return specs;
}

/**
 * Where an import from `from` leads: a core source (a `.js` specifier names its `.ts`), or the
 * declarations of a binary beside the core's `.js` glue. Throws for anything else.
 */
function sourceOf(spec: string, from: string): Source {
	const base = resolve(dirname(from), spec);
	if (base.startsWith(`${coreSrc}${sep}`)) {
		const stem = base.replace(/\.js$/, "");
		const src = [`${stem}.ts`, join(stem, "index.ts")].find((c) => existsSync(c));
		if (!src) throw new Error(`No core source for ${spec} (imported from ${from})`);
		return { src, dest: join(outDir, relative(coreSrc, src).replace(/\.ts$/, ".d.ts")) };
	}
	const declaration = base.replace(/\.js$/, ".d.ts");
	if (base.endsWith(".js") && existsSync(declaration)) {
		return {
			src: declaration,
			dest: join(outDir, "external", declaration.split(sep).pop() ?? ""),
		};
	}
	throw new Error(`Unhandled import ${spec} (imported from ${from})`);
}

/** The specifier that reaches `target` from the file written at `fromDest`, in the spec's form. */
function specifierFor(target: Source, spec: string, fromDest: string): string {
	const rel = relative(dirname(fromDest), target.dest).split(sep).join("/");
	const trimmed = spec.endsWith(".js")
		? rel.replace(/\.d\.ts$/, ".js")
		: rel.replace(/\.d\.ts$/, "");
	return trimmed.startsWith(".") ? trimmed : `./${trimmed}`;
}

/** The declarations of a copied file, with its relative imports pointed at their copies. */
function entryOf(file: Source, emitted: Map<string, string>, queue: Source[]): Entry {
	const raw = file.src.endsWith(".d.ts") ? readFileSync(file.src, "utf8") : emitted.get(file.src);
	if (raw === undefined) throw new Error(`No declarations emitted for ${file.src}`);
	const rewritten = raw.replace(
		/(\bfrom\s*|\bimport\(\s*)(["'])(\.[^"']*)\2/g,
		(_match, keyword: string, quote: string, spec: string) => {
			const target = sourceOf(spec, file.src);
			queue.push(target);
			return `${keyword}${quote}${specifierFor(target, spec, file.dest)}${quote}`;
		},
	);
	return { dest: file.dest, text: rewritten };
}

/**
 * The declarations of the core's `.ts` sources, emitted by one program so that inferred types are
 * exact. Errors in those sources fail the build.
 */
function declarationsOf(sources: string[]): Map<string, string> {
	const program = ts.createProgram(sources, {
		declaration: true,
		emitDeclarationOnly: true,
		module: ts.ModuleKind.ESNext,
		moduleResolution: ts.ModuleResolutionKind.Bundler,
		target: ts.ScriptTarget.ESNext,
		lib: ["lib.esnext.d.ts", "lib.dom.d.ts", "lib.dom.iterable.d.ts"],
		strict: true,
		types: [],
		skipLibCheck: true,
	});
	const errors = ts
		.getPreEmitDiagnostics(program)
		.filter((d) => d.category === ts.DiagnosticCategory.Error);
	if (errors.length > 0) {
		const messages = errors.map((d) => ts.flattenDiagnosticMessageText(d.messageText, "\n"));
		throw new Error(`The core's declarations do not check: ${messages.join("; ")}`);
	}
	const emitted = new Map<string, string>();
	program.emit(
		undefined,
		(fileName, text) => {
			if (fileName.endsWith(".d.ts"))
				emitted.set(resolve(fileName.replace(/\.d\.ts$/, ".ts")), text);
		},
		undefined,
		true,
	);
	return emitted;
}

/** Every file the seeds need, each once, keyed by its destination. */
function closureOf(seeds: Source[]): Map<string, Entry> {
	const emitted = declarationsOf(seeds.filter((s) => s.src.endsWith(".ts")).map((s) => s.src));
	const entries = new Map<string, Entry>();
	const queue = [...seeds];
	for (let file = queue.shift(); file; file = queue.shift()) {
		if (entries.has(file.dest)) continue;
		entries.set(file.dest, entryOf(file, emitted, queue));
	}
	return entries;
}

/** The index: each name re-exported from its copy. */
function indexText(exports: Map<string, string>): string {
	const lines = [...exports].map(
		([name, dest]) =>
			`export type { ${name} } from "./${relative(outDir, dest)
				.split(sep)
				.join("/")
				.replace(/\.d\.ts$/, "")}";`,
	);
	return `${lines.join("\n")}\n`;
}

/** Points every `$core` import in the built declarations at the index. */
async function rewriteDist(): Promise<number> {
	let count = 0;
	const indexPath = join(outDir, "index.js");
	for await (const path of new Bun.Glob("**/*.d.ts").scan({ cwd: dist, absolute: true })) {
		if (path.startsWith(`${outDir}${sep}`)) continue;
		const text = await Bun.file(path).text();
		if (!text.includes('"$core"') && !text.includes("'$core'")) continue;
		let rel = relative(dirname(path), indexPath).split(sep).join("/");
		if (!rel.startsWith(".")) rel = `./${rel}`;
		count += 1;
		await writeFile(path, text.replace(/(["'])\$core\1/g, `$1${rel}$1`));
	}
	return count;
}

/**
 * Copies the `$core` declarations `dist` uses into `dist/core-types`, and rewrites `dist` to them.
 * Returns how many names were copied.
 */
export async function copyCoreTypes(): Promise<number> {
	const names = await namesFromDist();
	if (names.size === 0) {
		console.log("No $core imports in dist: core-types left as they are.");
		return 0;
	}

	const specs = await indexSpecifiers();
	const exports = new Map<string, string>();
	const seeds: Source[] = [];
	for (const name of names) {
		const spec = specs.get(name);
		if (spec === undefined) throw new Error(`$core exports no ${name}: nothing to copy`);
		const seed = sourceOf(spec, coreIndex);
		seeds.push(seed);
		exports.set(name, seed.dest);
	}

	const entries = closureOf(seeds);
	await rm(outDir, { recursive: true, force: true });
	for (const entry of entries.values()) {
		await mkdir(dirname(entry.dest), { recursive: true });
		await writeFile(entry.dest, entry.text);
	}
	await writeFile(join(outDir, "index.d.ts"), indexText(exports));
	const rewritten = await rewriteDist();
	console.log(`Rewrote $core in ${String(rewritten)} declaration files`);
	return names.size;
}

if (import.meta.main) {
	const count = await copyCoreTypes();
	console.log(`Copied ${String(count)} $core names into packages/player/dist/core-types`);
}
