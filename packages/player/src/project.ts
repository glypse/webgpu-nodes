import type { PlayerClock, PlayerCore } from "./core";
import { compilePlayerCore, loadRawPlayer } from "./core-raw";
import type { ExportedPlan, ExportMeta } from "./exported";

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

/** The magic that marks a `project.bin` whose bytes after it are deflate-raw compressed. */
const COMPRESSED = "WGNZ";

/** The player core binaries fetched so far, by URL, compiled once per page. */
const compiled = new Map<string, Promise<WebAssembly.Module>>();

function playerCoreModule(url: string): Promise<WebAssembly.Module> {
	let module = compiled.get(url);
	if (!module) {
		module = fetch(url)
			.then((response) => {
				if (!response.ok)
					throw new Error(`Fetching the player: HTTP ${String(response.status)}`);
				return response.arrayBuffer();
			})
			.then(compilePlayerCore);
		compiled.set(url, module);
	}
	return module;
}

/**
 * The project file's bytes as the player reads them: a compressed file is inflated, any
 * other is returned as it is.
 */
export async function readProjectBytes(bytes: Uint8Array): Promise<Uint8Array> {
	const magic = new TextDecoder().decode(bytes.subarray(0, COMPRESSED.length));
	if (magic !== COMPRESSED) return bytes;
	const body = new Blob([new Uint8Array(bytes.subarray(COMPRESSED.length))]);
	const inflated = body.stream().pipeThrough(new DecompressionStream("deflate-raw"));
	return new Uint8Array(await new Response(inflated).arrayBuffer());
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
 * Loads the export at `url`: its plan into a new player core, from the binary at
 * `playerCoreUrl`, and its render plan and metadata. Rejects when the file can't be
 * fetched or read.
 */
export async function loadProject(url: string, playerCoreUrl: string): Promise<LoadedProject> {
	const [response, module] = await Promise.all([fetch(url), playerCoreModule(playerCoreUrl)]);
	if (!response.ok) throw new Error(`Fetching ${url}: HTTP ${String(response.status)}`);
	const bytes = await readProjectBytes(new Uint8Array(await response.arrayBuffer()));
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
