import type * as PrintBindings from "../../wasm/export_print.js";
// The two WebAssembly modules the editor loads when it first needs them, each apart from the
// core: ELK, which lays out a graph, and Oxc, which prints an export's code. The page's first
// download holds neither. A load that fails is an error for whoever asked, and the next ask
// loads again.
import type * as LayoutBindings from "../../wasm/graph_layout.js";
import type { LayoutGraph } from "../generated/LayoutGraph";
import type { LayoutPlacement } from "../generated/LayoutPlacement";
import type { PrintMode } from "../generated/PrintMode";
import { compileWasm } from "./wasm-file";

const forgetters: (() => void)[] = [];

/** Loads a module once, and again after a load that failed. */
function once<T>(what: string, load: () => Promise<T>): () => Promise<T> {
	let loading: Promise<T> | undefined;
	forgetters.push(() => {
		loading = undefined;
	});
	return () => {
		loading ??= load().catch((cause: unknown) => {
			loading = undefined;
			const reason = cause instanceof Error ? cause.message : String(cause);
			throw new Error(`The ${what} couldn't be loaded: ${reason}`, { cause });
		});
		return loading;
	};
}

/** Drops the modules loaded so far, so the next use loads them again. For tests of a load. */
export function forgetLoadedModules(): void {
	for (const forget of forgetters) forget();
}

const layoutModule = once("layout engine", async (): Promise<typeof LayoutBindings> => {
	const url = new URL("../../wasm/graph_layout_bg.wasm", import.meta.url);
	const [bindings, module] = await Promise.all([
		import("../../wasm/graph_layout.js"),
		compileWasm(url),
	]);
	await bindings.default({ module_or_path: module });
	return bindings;
});

const printModule = once("code printer", async (): Promise<typeof PrintBindings> => {
	const url = new URL("../../wasm/export_print_bg.wasm", import.meta.url);
	const [bindings, module] = await Promise.all([
		import("../../wasm/export_print.js"),
		compileWasm(url),
	]);
	await bindings.default({ module_or_path: module });
	return bindings;
});

/** The bytes `text` writes in base64. */
function fromBase64(text: string): Uint8Array {
	if (typeof Uint8Array.fromBase64 === "function") return Uint8Array.fromBase64(text);
	const binary = atob(text);
	const bytes = new Uint8Array(binary.length);
	for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
	return bytes;
}

/**
 * The ELK graphs, laid out: for each, the placement of its nodes. The graph goes to the module as
 * the bytes the core wrote, and the positions come back as numbers.
 */
export async function layOutGraphs(graphs: readonly LayoutGraph[]): Promise<LayoutPlacement[]> {
	const engine = await layoutModule();
	return graphs.map(({ graph, ...question }) => ({
		...question,
		// ELK places no node `NaN` stands for, which JSON writes as `null`.
		positions: Array.from(engine.layoutPositions(fromBase64(graph)), (at) =>
			Number.isNaN(at) ? null : at,
		),
	}));
}

/** A text to print, and what to print it as. */
export type PrintJob = { file: string; source: string; mode: PrintMode };

/** The texts printed, in the order of the jobs; a text that doesn't parse is an error naming its file. */
export async function printTexts(jobs: readonly PrintJob[]): Promise<string[]> {
	const printer = await printModule();
	const printed = JSON.parse(printer.printFiles(JSON.stringify(jobs))) as (
		{ text: string } | { error: string }
	)[];
	return printed.map((answer, i) => {
		if ("error" in answer) {
			throw new Error(`the generated ${jobs[i]?.file ?? ""} doesn't parse: ${answer.error}`);
		}
		return answer.text;
	});
}

/**
 * Starts loading both modules when the browser has nothing else to do, so the first layout or
 * export finds them loaded. A failure here is not reported: the use that needs the module asks again.
 */
export function preloadEditorModules(): void {
	const load = () => {
		for (const module of [layoutModule, printModule]) module().catch(() => undefined);
	};
	const idle = (
		globalThis as {
			requestIdleCallback?: (callback: () => void, options: { timeout: number }) => number;
		}
	).requestIdleCallback;
	if (idle) idle(load, { timeout: 10_000 });
	else setTimeout(load, 2_000);
}
