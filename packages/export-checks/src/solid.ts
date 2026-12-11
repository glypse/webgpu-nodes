import { transform } from "@solidjs/compiler";
import ts from "typescript";

/** A source file the check reads: its path, for the report, and its text. */
export type SourceFile = { readonly path: string; readonly contents: string };

/** What the Solid compiler reported for a component: its errors, and its warnings, one line each. */
export type SolidReport = { readonly errors: string[]; readonly warnings: string[] };

/**
 * Compiles a Solid 2 component to DOM code with `@solidjs/compiler`, the native compiler
 * the `@solidjs/web` runtime is built for. Its dev output is checked: the names it carries
 * for the reactive graph are part of what a user sees in the console.
 */
export function compileSolid(file: SourceFile): SolidReport {
	// The compiler reports through its thrown errors; anything it logs while it runs is a warning.
	const logged: string[] = [];
	const { warn, error: logError } = console;
	console.warn = (...args: unknown[]) => logged.push(args.map(String).join(" "));
	console.error = (...args: unknown[]) => logged.push(args.map(String).join(" "));
	try {
		transform(file.contents, {
			filename: file.path,
			generate: "dom",
			dev: true,
			validate: true,
		});
		return { errors: [], warnings: logged };
	} catch (error) {
		return {
			errors: [error instanceof Error ? error.message : String(error)],
			warnings: logged,
		};
	} finally {
		console.warn = warn;
		console.error = logError;
	}
}

/** Type-checking options for a Solid 2 wrapper: strict, Solid's JSX, and TypeScript's bundler resolution. */
function compilerOptions(javascript: boolean): ts.CompilerOptions {
	return {
		strict: true,
		noEmit: true,
		skipLibCheck: false,
		target: ts.ScriptTarget.ES2022,
		module: ts.ModuleKind.ESNext,
		moduleResolution: ts.ModuleResolutionKind.Bundler,
		lib: ["lib.esnext.d.ts", "lib.dom.d.ts", "lib.dom.iterable.d.ts"],
		jsx: ts.JsxEmit.Preserve,
		jsxImportSource: "@solidjs/web",
		types: [],
		allowJs: javascript,
		checkJs: javascript,
	};
}

/**
 * The type errors of `entry`, one line each. `ambient` files join the program, for the
 * declarations a JavaScript export can't carry (its tag's JSX type); other files are checked
 * for what `entry` needs only.
 */
export function typeCheckSolid(
	entry: string,
	javascript: boolean,
	ambient: string[] = [],
): string[] {
	const options = compilerOptions(javascript);
	const program = ts.createProgram([entry, ...ambient], options);
	const file = program.getSourceFile(entry);
	if (!file) return [`${entry}: the file is missing from the program`];
	const diagnostics = [
		...program.getSyntacticDiagnostics(file),
		...program.getSemanticDiagnostics(file),
	];
	return diagnostics.map((diagnostic) => {
		const message = ts.flattenDiagnosticMessageText(diagnostic.messageText, "\n");
		if (!diagnostic.file || diagnostic.start === undefined) return message;
		const { line, character } = diagnostic.file.getLineAndCharacterOfPosition(diagnostic.start);
		return `${diagnostic.file.fileName}:${String(line + 1)}:${String(character + 1)} ${message}`;
	});
}
