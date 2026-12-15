// The ring a live input's worklet writes its blocks to and the frame reads from.
// Shared by both threads, so it imports nothing.

/** Blocks a ring holds: about 0.7 s of 128-sample blocks at 48 kHz. */
export const RING_BLOCKS = 512;

/** The header's Int32 entries: the blocks written, and the worklet's dropped quanta. */
export const HEADER_BLOCKS = 0;
export const HEADER_DROPPED = 1;
export const HEADER_LENGTH = 2;

export type Ring = {
	header: SharedArrayBuffer;
	data: SharedArrayBuffer;
	blocks: number;
	slotLength: number;
};

export function createRing(slotLength: number): Ring {
	return {
		header: new SharedArrayBuffer(4 * HEADER_LENGTH),
		data: new SharedArrayBuffer(4 * RING_BLOCKS * slotLength),
		blocks: RING_BLOCKS,
		slotLength,
	};
}
