import initBindings, * as bindings from "../../wasm/core_wasm.js";

export type CoreBindings = typeof bindings;

type BunGlobal = { file(path: URL): { arrayBuffer(): Promise<ArrayBuffer> } };
type NodeFs = { readFileSync(path: URL): Uint8Array };
type NodeGlobal = { process?: { getBuiltinModule?(id: "node:fs"): NodeFs | undefined } };

let memory: WebAssembly.Memory | undefined;

/**
 * The bytes of a file beside this module, read by Bun or Node. A browser has
 * no file system: it fetches the binary instead, so this is `undefined` there.
 */
async function readLocal(url: URL): Promise<Uint8Array | undefined> {
	const bun = (globalThis as { Bun?: BunGlobal }).Bun;
	if (bun) return new Uint8Array(await bun.file(url).arrayBuffer());
	const fs = (globalThis as NodeGlobal).process?.getBuiltinModule?.("node:fs");
	return fs?.readFileSync(url);
}

async function load(): Promise<CoreBindings> {
	const bytes = await readLocal(new URL("../../wasm/core_wasm_bg.wasm", import.meta.url));
	const output = bytes ? await initBindings({ module_or_path: bytes }) : await initBindings();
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
