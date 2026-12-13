import { core } from "../wasm/init";
import { setGroupsBackend } from "./backend";

// The package's entry: the facade, driven by the WebAssembly core. A script host
// (the MCP server's QuickJS) loads `facade.ts` and sets its own backend instead.
setGroupsBackend(core());

export * from "./facade";
