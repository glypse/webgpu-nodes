/**
 * Copies the core's player binaries (`packages/core/player-wasm/player-core*.wasm`, built by
 * `core:build-player-wasm`) into `wasm/` beside the player's JS, where the package and the inline
 * export both find them.
 */
import { mkdir, rm } from "node:fs/promises";
import { basename, join } from "node:path";

const player = join(import.meta.dir, "..");

/** Copies every player binary from `from` into `to`, replacing what `to` held. Returns their names. */
export async function copyWasm(from: string, to: string): Promise<string[]> {
	const names = await Array.fromAsync(new Bun.Glob("player-core*.wasm").scan({ cwd: from }));
	if (names.length === 0)
		throw new Error(`No player binaries in ${from}: run core:build-player-wasm.`);
	await rm(to, { recursive: true, force: true });
	await mkdir(to, { recursive: true });
	for (const name of names.sort()) {
		await Bun.write(join(to, basename(name)), Bun.file(join(from, name)));
	}
	return names.sort();
}

if (import.meta.main) {
	const names = await copyWasm(join(player, "../core/player-wasm"), join(player, "wasm"));
	console.log(`Copied ${names.join(", ")} to packages/player/wasm`);
}
