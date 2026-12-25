import initBindings, * as bindings from "../../wasm/core_wasm.js";
import { coreWasmModule, setCoreWasmModule } from "./module";
import { compileWasm } from "./wasm-file";

export type CoreBindings = typeof bindings;

let memory: WebAssembly.Memory | undefined;

/**
 * The compiled core: the module this realm already has (a worker gets the page's),
 * else compiled from the bytes beside this module, read from disk or fetched once.
 */
async function compiledCore(): Promise<WebAssembly.Module> {
	const existing = coreWasmModule();
	if (existing) return existing;
	const wasmUrl = new URL("../../wasm/core_wasm_bg.wasm", import.meta.url);
	const module = await compileWasm(wasmUrl);
	setCoreWasmModule(module);
	return module;
}

async function load(): Promise<CoreBindings> {
	const output = await initBindings({ module_or_path: await compiledCore() });
	memory = output.memory;
	return bindings;
}

/** The WebAssembly core's linear memory, where player commands are written. */
export function coreMemory(): WebAssembly.Memory {
	if (!memory) throw new Error("The WebAssembly core isn't loaded yet.");
	return memory;
}

/**
 * Top-level await: any module importing this one waits for the WebAssembly
 * core, so static data and `GraphModel` can be read synchronously after it.
 */
const loaded = await load();

/** Resolves once the WebAssembly core is loaded; the bindings are then available synchronously. */
export function initCore(): Promise<CoreBindings> {
	return Promise.resolve(loaded);
}

/** The loaded bindings. */
export function core(): CoreBindings {
	return loaded;
}

/** The WebAssembly core's bindings, for code that wraps the classes they export. */
export function coreBindings(): CoreBindings {
	return loaded;
}
