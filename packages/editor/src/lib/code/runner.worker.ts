// The script runner's worker: loads the core WebAssembly and runs group scripts
// through Comlink. Loaded only when the code pane opens.
import * as Comlink from "comlink";

import { type RunResult, runScript } from "./runner";

Comlink.expose({
	run: (code: string): Promise<RunResult> => runScript(code),
});
