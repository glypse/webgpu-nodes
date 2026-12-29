import type { GraphManager } from "./graph-manager.svelte";
import type { Preview } from "./preview.svelte";

/**
 * Ends the recording being made, puts it in the project as a recording and plays it as the live
 * inputs, which is what the editor picks once a recording is stopped.
 */
export async function finishRecording(graph: GraphManager, preview: Preview): Promise<void> {
	const asset = await preview.stopRecording((bytes) => graph.addRecording(bytes));
	if (asset) await pickRecording(preview, asset.id);
}

/**
 * Plays the recording `asset` as the live inputs (`undefined`: the devices). A recording that
 * can't be played is said on the preview, as its reason says.
 */
export async function pickRecording(preview: Preview, asset: string | undefined): Promise<void> {
	try {
		await preview.playRecording(asset);
	} catch (error) {
		preview.recordingNotice = {
			title: "The recording can't be played",
			message: error instanceof Error ? error.message : String(error),
		};
	}
}
