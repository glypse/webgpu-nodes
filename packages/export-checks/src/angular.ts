import { dirname, join } from "node:path";

import { type AngularCompilerOptions, performCompilation } from "@angular/compiler-cli";
import ts from "typescript";

/** A source file the check reads: its absolute path, and its text. */
export type SourceFile = { readonly path: string; readonly contents: string };

/** What the Angular compiler reported: its diagnostics, one line each, and the JavaScript it emitted. */
export type AngularReport = {
	readonly diagnostics: string[];
	/** Emitted files by their path: `.js` beside each TypeScript source the program compiled. */
	readonly emitted: ReadonlyMap<string, string>;
};

const PLAYER_ELEMENT = join(import.meta.dir, "../../../packages/player/src/element.ts");

/** The export's element imports its player from `$player/element`; resolved to the player's source here. */
const PATHS: Record<string, string[]> = { "$player/element": [PLAYER_ELEMENT] };

/**
 * Compiles `roots` ahead of time with `@angular/compiler-cli` (ngtsc), the way `ngc` does: strict
 * TypeScript, `strictTemplates`, full template type-checking, and an emit of every file it compiles.
 *
 * `files` are virtual: they're read in place of the disk, at their absolute paths, so a test can
 * compile generated files that aren't written anywhere. Everything else resolves from the disk, so
 * bare imports such as `@angular/core` resolve from this package's pinned frameworks.
 *
 * The TypeScript is this package's (6.0.x, the version `@angular/compiler-cli` is pinned against):
 * the import of `typescript` here and the compiler's own resolve to the same copy.
 */
export function compileAngular(
	roots: readonly string[],
	files: readonly SourceFile[] = [],
): AngularReport {
	const virtual = new Map(files.map((file) => [file.path, file.contents]));
	const options: AngularCompilerOptions = {
		strict: true,
		strictTemplates: true,
		target: ts.ScriptTarget.ES2022,
		module: ts.ModuleKind.ES2022,
		moduleResolution: ts.ModuleResolutionKind.Bundler,
		useDefineForClassFields: false,
		// `esnext.disposable`: the player's generated types use `Symbol.dispose`, which a consumer needs too.
		lib: [
			"lib.es2022.d.ts",
			"lib.esnext.disposable.d.ts",
			"lib.dom.d.ts",
			"lib.dom.iterable.d.ts",
		],
		types: [],
		paths: PATHS,
		// Needed only because this checks the player's source, not its built types. That source reaches two
		// packages that redeclare TypeScript 6.0's DOM lib: `@webgpu/types` 0.1.74 (its WebGPU types, which
		// lib.dom.d.ts now declares too) and `@types/dom-webcodecs` through `mediabunny`. A consumer of the
		// built `dist` doesn't reach either (`dist/element.d.ts` and `dist/index.d.ts` type-check with
		// skipLibCheck off), so this is the test setup's, not a player type error.
		skipLibCheck: true,
		sourceMap: false,
	};

	// The directories the virtual files are in, and above them, so their imports resolve.
	const directories = new Set<string>();
	for (const name of virtual.keys()) {
		for (let dir = dirname(name); !directories.has(dir); dir = dirname(dir)) {
			directories.add(dir);
			if (dirname(dir) === dir) break;
		}
	}

	const base = ts.createCompilerHost(options, true);
	const host: ts.CompilerHost = {
		...base,
		directoryExists: (dir) => directories.has(dir) || (base.directoryExists?.(dir) ?? false),
		fileExists: (name) => virtual.has(name) || base.fileExists(name),
		readFile: (name) => virtual.get(name) ?? base.readFile(name),
		getSourceFile: (name, language, onError, shouldCreate) => {
			const text = virtual.get(name);
			if (text === undefined)
				return base.getSourceFile(name, language, onError, shouldCreate);
			return ts.createSourceFile(name, text, language, true);
		},
	};
	const emitted = new Map<string, string>();
	const writeFile: ts.WriteFileCallback = (name, text) => {
		emitted.set(name, text);
	};

	const result = performCompilation({
		rootNames: [...roots],
		options,
		host,
		emitCallback: ({ program, targetSourceFile, customTransformers }) =>
			program.emit(targetSourceFile, writeFile, undefined, false, customTransformers),
	});
	const all = [...result.diagnostics, ...(result.emitResult?.diagnostics ?? [])];
	return {
		diagnostics: all.map(format),
		emitted,
	};
}

/** A diagnostic as one line: where it is, then its message. */
function format(diagnostic: ts.Diagnostic): string {
	const message = ts.flattenDiagnosticMessageText(diagnostic.messageText, "\n");
	if (!diagnostic.file || diagnostic.start === undefined) return message;
	const { line, character } = diagnostic.file.getLineAndCharacterOfPosition(diagnostic.start);
	return `${diagnostic.file.fileName}:${String(line + 1)}:${String(character + 1)} ${message}`;
}
