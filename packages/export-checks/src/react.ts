import { join } from "node:path";

import ts from "typescript";

/** A source file the check reads: its path, for the report, and its text. */
export type SourceFile = { readonly path: string; readonly contents: string };

/** What the React check found: the type errors and transform errors, one line each, and the transformed JavaScript. */
export type ReactReport = { readonly errors: string[]; readonly output: string };

/**
 * The directory the wrapper is checked as if it sat in, beside the package's own sources: a
 * module resolves `react` from `node_modules` above it, so the pinned @types/react is the one
 * checked against. The file is never written; the host serves its text.
 */
const VIRTUAL = join(import.meta.dir, ".react-check");

/**
 * Type-checks a React wrapper with the pinned TypeScript and @types/react, strict, with the
 * React JSX transform, and transforms it with the same JSX setting. A `.tsx` file is checked as
 * TypeScript; a `.jsx` file as JavaScript with `checkJs`. `modules` are the files the wrapper
 * imports beside it (the element's module, for its side-effect import), checked with it.
 */
export function compileReact(file: SourceFile, modules: readonly SourceFile[] = []): ReactReport {
	const typed = file.path.endsWith(".tsx");
	const fileName = join(VIRTUAL, file.path);
	const sources = new Map<string, SourceFile>(
		[file, ...modules].map((source) => [join(VIRTUAL, source.path), source]),
	);
	const jsx = ts.JsxEmit.ReactJSX;
	const options: ts.CompilerOptions = {
		allowJs: !typed,
		checkJs: !typed,
		isolatedModules: true,
		jsx,
		lib: ["lib.esnext.d.ts", "lib.dom.d.ts", "lib.dom.iterable.d.ts"],
		module: ts.ModuleKind.ESNext,
		moduleResolution: ts.ModuleResolutionKind.Bundler,
		noEmit: true,
		noFallthroughCasesInSwitch: true,
		noImplicitOverride: true,
		noImplicitReturns: true,
		noUnusedLocals: true,
		skipLibCheck: true,
		strict: true,
		target: ts.ScriptTarget.ESNext,
		types: [],
		verbatimModuleSyntax: true,
	};

	const host = ts.createCompilerHost(options);
	const getSourceFile = host.getSourceFile.bind(host);
	host.getSourceFile = (name, languageVersion, onError, create) => {
		const source = sources.get(name);
		if (!source) return getSourceFile(name, languageVersion, onError, create);
		const kind = name.endsWith(".tsx")
			? ts.ScriptKind.TSX
			: name.endsWith(".jsx")
				? ts.ScriptKind.JSX
				: ts.ScriptKind.TS;
		return ts.createSourceFile(name, source.contents, languageVersion, true, kind);
	};
	const fileExists = host.fileExists.bind(host);
	host.fileExists = (name) => sources.has(name) || fileExists(name);
	const directoryExists = host.directoryExists?.bind(host);
	host.directoryExists = (name) => name === VIRTUAL || (directoryExists?.(name) ?? false);
	const readFile = host.readFile.bind(host);
	host.readFile = (name) => sources.get(name)?.contents ?? readFile(name);

	const program = ts.createProgram([fileName], options, host);
	const errors = ts
		.getPreEmitDiagnostics(program)
		.filter((d) => d.category === ts.DiagnosticCategory.Error)
		.map((d) => {
			const text = ts.flattenDiagnosticMessageText(d.messageText, "\n");
			if (!d.file || d.start === undefined) return text;
			const { line, character } = d.file.getLineAndCharacterOfPosition(d.start);
			return `${d.file.fileName}:${String(line + 1)}:${String(character + 1)} ${text}`;
		});

	const transpiled = ts.transpileModule(file.contents, {
		fileName,
		reportDiagnostics: true,
		compilerOptions: { jsx, module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ESNext },
	});
	for (const d of transpiled.diagnostics ?? []) {
		errors.push(`transform: ${ts.flattenDiagnosticMessageText(d.messageText, "\n")}`);
	}
	return { errors, output: transpiled.outputText };
}
