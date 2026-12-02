import initBindings, * as bindings from "../../wasm/core_wasm.js";

export type CoreBindings = typeof bindings;

type BunGlobal = { file(path: URL): { arrayBuffer(): Promise<ArrayBuffer> } };

let loaded: CoreBindings | undefined;
let loading: Promise<CoreBindings> | undefined;

/**
 * Loads the WebAssembly core once; later calls share the first. Bun doesn't
 * fetch `file:` URLs the way the browser does, so there the bytes are read and
 * handed to the initialiser.
 */
export function initCore(): Promise<CoreBindings> {
	loading ??= load();
	return loading;
}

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
	loaded = bindings;
	return bindings;
}

/** The loaded bindings; throws until `initCore` has resolved. */
export function core(): CoreBindings {
	if (!loaded) throw new Error("the WebAssembly core isn't loaded: await initCore() first");
	return loaded;
}
