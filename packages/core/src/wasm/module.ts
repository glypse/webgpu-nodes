// The compiled WebAssembly core, shared between realms. The page compiles it once
// and posts the module to the runner worker, which instantiates it without fetching
// the bytes again. This file imports nothing, so a worker can set the module before
// `init.ts` (which loads the core) is evaluated.

let compiled: WebAssembly.Module | undefined;

/** The compiled core, once this realm has one. */
export function coreWasmModule(): WebAssembly.Module | undefined {
	return compiled;
}

/** Records the compiled core, or a module the host compiled for this realm. The first one wins. */
export function setCoreWasmModule(module: WebAssembly.Module): void {
	compiled ??= module;
}
