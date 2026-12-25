// Reading and compiling a `.wasm` file beside the package: from disk in Bun or Node, fetched in a browser.

type BunGlobal = { file(path: URL): { arrayBuffer(): Promise<ArrayBuffer> } };
type NodeFs = { readFileSync(path: URL): Uint8Array };
type NodeGlobal = { process?: { getBuiltinModule?(id: "node:fs"): NodeFs | undefined } };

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

/** `url`, compiled: read from disk where there is a file system, else fetched once. */
export async function compileWasm(url: URL): Promise<WebAssembly.Module> {
	const bytes = await readLocal(url);
	return bytes
		? WebAssembly.compile(Uint8Array.from(bytes))
		: WebAssembly.compileStreaming(fetch(url));
}
