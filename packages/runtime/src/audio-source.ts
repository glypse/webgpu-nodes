import type { BlockTrack } from "$core";
import type { BlockSource } from "$player";

/** A block analysis as the plans read it. A Block to Frame node the analysis doesn't have reads as 0. */
export function blockSourceOf(track: BlockTrack): BlockSource {
	return {
		hold: (node, time, delta) => {
			const value = track.hold(node, time, delta);
			return Number.isNaN(value) ? 0 : value;
		},
		arrayAt: (node, handle, time) => track.arrayAt(node, handle, time),
	};
}
