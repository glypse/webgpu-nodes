import { compile } from "svelte/compiler";

/** A source file the check reads: its path, for the report, and its text. */
export type SourceFile = { readonly path: string; readonly contents: string };

/** What the Svelte compiler reported for a component: its errors, and its warnings, one line each. */
export type SvelteReport = { readonly errors: string[]; readonly warnings: string[] };

/**
 * Compiles a Svelte 5 component for the client. A `lang="ts"` script is stripped
 * of its types by the compiler itself, as Svelte 5 does, so no preprocessor runs.
 */
export function compileSvelte(file: SourceFile): SvelteReport {
	try {
		const result = compile(file.contents, { filename: file.path, generate: "client" });
		return {
			errors: [],
			warnings: result.warnings.map((w) => `${w.code}: ${w.message}`),
		};
	} catch (error) {
		return {
			errors: [error instanceof Error ? error.message : String(error)],
			warnings: [],
		};
	}
}
