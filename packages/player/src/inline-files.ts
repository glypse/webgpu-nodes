/**
 * The files of the inline player an export carries, from the bundle `player:build-inline` writes
 * into `inline/`. Shared by the editor's export and the export UI tests, so both put the same
 * files beside an export.
 */

/** `inline/manifest.json`: the bundle's entry, and the files every export needs and the video-only ones. */
export type InlineManifest = {
	format: number;
	entry: string;
	files: string[];
	video: string[];
};

/** What an inline export needs of the player: its tier's binary, and whether a video is in it. */
export type InlinePlayerNeeds = { wasm: string; video: boolean };

/**
 * The paths, relative to `inline/`, of the files an inline export of `player` carries: the element
 * and its chunks (`js/`), the video-only chunks when the export has video, and only the binary of
 * its tier. An export holds each under `player/` at the same path.
 */
export function inlinePlayerFiles(manifest: InlineManifest, player: InlinePlayerNeeds): string[] {
	return [
		...manifest.files.filter((path) => path.startsWith("js/")),
		...(player.video ? manifest.video : []),
		`wasm/${player.wasm}`,
	];
}
