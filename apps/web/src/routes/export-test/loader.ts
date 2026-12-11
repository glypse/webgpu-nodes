import { compilePlayerCore, loadRawPlayer } from "$player";
import { ShaderElement } from "$player/element";

import planUrl from "./generated/plan.bin?url";
import wasmUrl from "./generated/player-core.wasm?url";

// The export doesn't ship its player yet, so the page supplies one: the raw
// player core, with the plan the WebAssembly core made for this project.
ShaderElement.loadPlayer = async () => {
	const [wasm, plan] = await Promise.all([
		fetch(wasmUrl).then((response) => response.arrayBuffer()),
		fetch(planUrl).then((response) => response.arrayBuffer()),
	]);
	return loadRawPlayer(await compilePlayerCore(wasm), new Uint8Array(plan));
};
