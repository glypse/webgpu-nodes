// The code pane's Oxc module (`crates/code-tools`): stripping TypeScript, linting and
// formatting scripts. It's a separate WebAssembly module, loaded on first use, so only
// the code pane (in its worker) pays for it.

import initBindings, * as bindings from "../../code-tools-wasm/code_tools.js";

/** A script with its types removed, and the version 3 source map from its lines to the original's. */
export type Stripped = { code: string; map: string };

/** A failure at a line (one-based) of the source, when the parser names one. */
export type ToolError = { message: string; line?: number };

export type StripResult = ({ ok: true } & Stripped) | { ok: false; error: ToolError };

/** One lint problem, in CodeMirror's offsets (UTF-16 units). */
export type LintDiagnostic = {
	message: string;
	severity: "error" | "warning" | "info";
	rule?: string;
	/** The one-based line the problem starts on. */
	line: number;
	from: number;
	to: number;
};

export type FormatResult = { ok: true; code: string } | { ok: false; error: ToolError };

/** The module's exports, as JSON strings (see `crates/code-tools/src/wasm.rs`). */
type Exports = {
	strip(source: string): string;
	lint(source: string): string;
	format(source: string): string;
};

type BunGlobal = { file(path: URL): { arrayBuffer(): Promise<ArrayBuffer> } };
type NodeFs = { readFileSync(path: URL): Uint8Array };
type NodeGlobal = { process?: { getBuiltinModule?(id: "node:fs"): NodeFs | undefined } };

/** The bytes of a file beside this module, read by Bun or Node. A browser fetches the binary instead. */
async function readLocal(url: URL): Promise<Uint8Array | undefined> {
	const bun = (globalThis as { Bun?: BunGlobal }).Bun;
	if (bun) return new Uint8Array(await bun.file(url).arrayBuffer());
	const fs = (globalThis as NodeGlobal).process?.getBuiltinModule?.("node:fs");
	return fs?.readFileSync(url);
}

let loading: Promise<Exports> | undefined;

/** Loads the module once: the first call fetches it, the rest share it. */
function load(): Promise<Exports> {
	loading ??= (async () => {
		const url = new URL("../../code-tools-wasm/code_tools_bg.wasm", import.meta.url);
		const bytes = await readLocal(url);
		if (bytes) await initBindings({ module_or_path: bytes });
		else await initBindings();
		return bindings;
	})();
	return loading;
}

/** Strips the types of a script, keeping its lines, with a source map back to the script. */
export async function strip(source: string): Promise<StripResult> {
	const exports = await load();
	const parsed = JSON.parse(exports.strip(source)) as Stripped | { error: ToolError };
	return "error" in parsed ? { ok: false, error: parsed.error } : { ok: true, ...parsed };
}

/** The lint problems of a script, under the default rules. Nothing is linted when it doesn't parse. */
export async function lint(source: string): Promise<LintDiagnostic[]> {
	const exports = await load();
	return JSON.parse(exports.lint(source)) as LintDiagnostic[];
}

/** A script, formatted with the formatter's defaults. */
export async function format(source: string): Promise<FormatResult> {
	const exports = await load();
	const parsed = JSON.parse(exports.format(source)) as { code: string } | { error: ToolError };
	return "error" in parsed ? { ok: false, error: parsed.error } : { ok: true, code: parsed.code };
}
