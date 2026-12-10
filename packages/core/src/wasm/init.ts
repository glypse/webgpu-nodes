import initBindings, * as bindings from "../../wasm/core_wasm.js";

export type CoreBindings = typeof bindings;

type BunGlobal = { file(path: URL): { arrayBuffer(): Promise<ArrayBuffer> } };

async function load(): Promise<CoreBindings> {
	const bun = (globalThis as { Bun?: BunGlobal }).Bun;
	if (bun) {
		const bytes = await bun
			.file(new URL("../../wasm/core_wasm_bg.wasm", import.meta.url))
			.arrayBuffer();
		await initBindings({ module_or_path: bytes });
	} else {
		await initBindings();
	}
	return bindings;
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
