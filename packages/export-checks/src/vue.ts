import { join } from "node:path";

import ts from "typescript";

import type { SourceFile } from "./svelte";

/** The files the wrapper imports, beside it: the element's module, which the check stubs. */
export type VueModule = { readonly path: string; readonly contents: string };

/**
 * Type-checks a Vue wrapper with the TypeScript of this package, strict, with its JSX-free
 * render function and the pinned `vue` types. Its `./<tag>` import is the element's module,
 * stubbed here: the wrapper is typed by its own props and emits, not by the element's class.
 * The files are in memory, under this package's directory, so `vue` resolves from its
 * `node_modules`. Returns the diagnostics, one line each; empty when the wrapper is clean.
 */
export function checkVue(wrapper: SourceFile, element: VueModule): string[] {
	const dir = join(import.meta.dir, "__vue-check__");
	const files = new Map<string, string>([
		[join(dir, wrapper.path), wrapper.contents],
		[join(dir, element.path), element.contents],
	]);
	const options: ts.CompilerOptions = {
		strict: true,
		noEmit: true,
		allowJs: true,
		checkJs: true,
		target: ts.ScriptTarget.ES2022,
		module: ts.ModuleKind.ESNext,
		moduleResolution: ts.ModuleResolutionKind.Bundler,
		// @vue/compiler-core's declarations import @babel/types without depending on it, and
		// TypeScript looks for it beside the package's real path in Bun's global cache.
		paths: { "@babel/types": [join(import.meta.dir, "../node_modules/@babel/types")] },
		lib: ["lib.es2022.d.ts", "lib.dom.d.ts"],
		types: [],
		skipLibCheck: false,
		verbatimModuleSyntax: true,
	};
	const host = ts.createCompilerHost(options, true);
	const readFile = host.readFile.bind(host);
	const fileExists = host.fileExists.bind(host);
	const getSourceFile = host.getSourceFile.bind(host);
	const directoryExists = host.directoryExists?.bind(host);
	host.fileExists = (name) => files.has(name) || fileExists(name);
	host.directoryExists = (name) =>
		[...files.keys()].some((file) => file.startsWith(`${name}/`)) ||
		(directoryExists?.(name) ?? false);
	host.readFile = (name) => files.get(name) ?? readFile(name);
	host.getSourceFile = (name, languageVersion, ...rest) => {
		const text = files.get(name);
		if (text === undefined) return getSourceFile(name, languageVersion, ...rest);
		return ts.createSourceFile(name, text, languageVersion, true);
	};
	const program = ts.createProgram({ rootNames: [join(dir, wrapper.path)], options, host });
	return ts.getPreEmitDiagnostics(program).map((diagnostic) => {
		const message = ts.flattenDiagnosticMessageText(diagnostic.messageText, "\n");
		if (!diagnostic.file || diagnostic.start === undefined) return message;
		const { line, character } = diagnostic.file.getLineAndCharacterOfPosition(diagnostic.start);
		return `${diagnostic.file.fileName}:${String(line + 1)}:${String(character + 1)} ${message}`;
	});
}
