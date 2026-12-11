import type { PlayerClock, PlayerCore } from "./core";
import { compilePlayerCore, loadRawPlayer } from "./core-raw";
import type { ExportedPlan, ExportMeta } from "./exported";
import { PLAYER_CORE_WASM, type PlayerTier } from "./player-core-url";

/** An export's `project.bin`, loaded: its player core and clock, its render plan and metadata. */
export type LoadedProject = {
	/** The URL the file was loaded from; its assets are relative to it. */
	url: string;
	core: PlayerCore;
	clock: PlayerClock;
	plan: ExportedPlan;
	meta: ExportMeta;
};

/** The tags of `project.bin`'s sections, as `player_plan::file` writes them. */
const RENDER = "rndr";
const META = "meta";

/** The player core binary of each tier, compiled once per page. */
const compiled = new Map<PlayerTier, Promise<WebAssembly.Module>>();

function playerCoreModule(tier: PlayerTier): Promise<WebAssembly.Module> {
	let module = compiled.get(tier);
	if (!module) {
		module = fetch(PLAYER_CORE_WASM[tier])
			.then((response) => {
				if (!response.ok)
					throw new Error(`Fetching the player: HTTP ${String(response.status)}`);
				return response.arrayBuffer();
			})
			.then(compilePlayerCore);
		compiled.set(tier, module);
	}
	return module;
}

/**
 * The sections of a project file by tag. The file's header is read only after the player
 * core has accepted it, which checks the format's version.
 */
function readSections(bytes: Uint8Array): Map<string, Uint8Array> {
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	const count = view.getUint32(8, true);
	const decoder = new TextDecoder();
	const sections = new Map<string, Uint8Array>();
	for (let i = 0; i < count; i++) {
		const at = 12 + 12 * i;
		const tag = decoder.decode(bytes.subarray(at, at + 4));
		const offset = view.getUint32(at + 4, true);
		const length = view.getUint32(at + 8, true);
		sections.set(tag, bytes.subarray(offset, offset + length));
	}
	return sections;
}

/** A JSON section, as the type the export writes it as. */
function jsonSection(sections: Map<string, Uint8Array>, tag: string): unknown {
	const section = sections.get(tag);
	if (!section) throw new Error(`The project file has no \`${tag}\` section.`);
	return JSON.parse(new TextDecoder().decode(section));
}

/**
 * Loads the export at `url`, which was exported for `tier`: its plan into a new
 * player core of that tier, and its render plan and metadata. Rejects when the
 * file can't be fetched or read.
 */
export async function loadProject(url: string, tier: PlayerTier): Promise<LoadedProject> {
	const [response, module] = await Promise.all([fetch(url), playerCoreModule(tier)]);
	if (!response.ok) throw new Error(`Fetching ${url}: HTTP ${String(response.status)}`);
	const bytes = new Uint8Array(await response.arrayBuffer());
	const { core, clock } = loadRawPlayer(module, bytes);
	const sections = readSections(bytes);
	return {
		url,
		core,
		clock,
		plan: jsonSection(sections, RENDER) as ExportedPlan,
		meta: jsonSection(sections, META) as ExportMeta,
	};
}
