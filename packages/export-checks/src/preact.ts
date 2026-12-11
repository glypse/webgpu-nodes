import { join } from "node:path";

import ts from "typescript";

/** A source file the check reads: its path, for the report, and its text. */
export type SourceFile = { readonly path: string; readonly contents: string };

/** What the Preact check reports: the diagnostics of the wrapper and its element stub, one line each. */
export type PreactReport = { readonly errors: string[] };

/** The pinned package: the wrapper resolves `preact` and `typescript` from here, not from the caller. */
const PINNED = join(import.meta.dir, "..");

/**
 * Type-checks a Preact wrapper the way the export is used: strict, with the Preact JSX runtime
 * (`jsx: react-jsx`, `jsxImportSource: preact`), and `checkJs` for JavaScript. The wrapper and
 * its element stub are virtual files beside the pinned packages, so `preact` resolves to
 * the pinned 11.x types. The element is a stub, `export {}`: the wrapper only imports it.
 */
export function checkPreact(wrapper: SourceFile, element: SourceFile): PreactReport {
	const javascript = wrapper.path.endsWith(".jsx");
	const dir = join(PINNED, "export-check");
	const wrapperPath = join(dir, wrapper.path);
	const elementPath = join(dir, element.path);
	const files = new Map([
		[wrapperPath, wrapper.contents],
		[elementPath, element.contents],
	]);
	const options: ts.CompilerOptions = {
		strict: true,
		noEmit: true,
		skipLibCheck: false,
		jsx: ts.JsxEmit.ReactJSX,
		jsxImportSource: "preact",
		module: ts.ModuleKind.ESNext,
		moduleResolution: ts.ModuleResolutionKind.Bundler,
		target: ts.ScriptTarget.ESNext,
		lib: ["lib.esnext.d.ts", "lib.dom.d.ts"],
		types: [],
		allowJs: javascript,
		checkJs: javascript,
	};
	const host = ts.createCompilerHost(options);
	const getSourceFile = host.getSourceFile.bind(host);
	host.fileExists = (name) => files.has(name) || ts.sys.fileExists(name);
	host.directoryExists = (name) =>
		name === dir ||
		[...files.keys()].some((f) => f.startsWith(`${name}/`)) ||
		ts.sys.directoryExists(name);
	host.readFile = (name) => files.get(name) ?? ts.sys.readFile(name);
	host.getSourceFile = (name, languageVersion, onError, shouldCreate) => {
		const text = files.get(name);
		if (text === undefined) return getSourceFile(name, languageVersion, onError, shouldCreate);
		return ts.createSourceFile(name, text, languageVersion, true);
	};
	const program = ts.createProgram({ rootNames: [wrapperPath], options, host });
	const errors = ts
		.getPreEmitDiagnostics(program)
		.filter(
			(diagnostic) =>
				diagnostic.file?.fileName === wrapperPath ||
				diagnostic.file?.fileName === elementPath,
		)
		.map((diagnostic) => {
			const line = diagnostic.file
				? diagnostic.file.getLineAndCharacterOfPosition(diagnostic.start ?? 0).line + 1
				: undefined;
			const where = diagnostic.file ? `${diagnostic.file.fileName}:${String(line)}` : "";
			return `${where} TS${String(diagnostic.code)}: ${ts.flattenDiagnosticMessageText(diagnostic.messageText, "\n")}`;
		});
	return { errors };
}

/**
 * The wrapper compiled to JavaScript by Bun's transpiler with the same JSX settings, the way a
 * bundler does it. Its JSX must call `preact/jsx-runtime`.
 */
export function transpilePreact(wrapper: SourceFile): string {
	const javascript = wrapper.path.endsWith(".jsx");
	const transpiler = new Bun.Transpiler({
		loader: javascript ? "jsx" : "tsx",
		tsconfig: { compilerOptions: { jsx: "react-jsx", jsxImportSource: "preact" } },
	});
	return transpiler.transformSync(wrapper.contents);
}
