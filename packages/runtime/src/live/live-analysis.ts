import type { LiveLayout } from "$core";
import type { BlockSource } from "$player";

import { HEADER_BLOCKS, type Ring } from "./ring";

type Hold = {
	node: string;
	reduction: LiveLayout["holds"][number]["reduction"];
	latest: number;
	peak: number;
	sum: number;
	count: number;
	/** The value the last window that had blocks in it reduced to. */
	last: number;
};

/**
 * The block analysis of a live input, read by the frame. `snapshot` takes the
 * blocks written since the previous one into the frame's window, and `hold`
 * reduces that window, so a frame's value covers the time since the last frame.
 * `arrayAt` is the latest block's array. The `time` arguments are ignored: a
 * live input has no timeline to seek in.
 */
export class LiveAnalysis implements BlockSource {
	/** Blocks overwritten before they were read: the frame missed or read them torn. */
	overruns = 0;

	private ring?: Ring;
	private taps: LiveLayout["taps"] = [];
	private next = 0;
	private windowBlocks = 0;
	private holds: Hold[] = [];
	private scratch = new Float32Array(0);
	private latest = new Float32Array(0);
	private hasLatest = false;

	/** Reads `ring`, which a program with `layout` writes; the blocks already written are skipped. */
	reset(layout: LiveLayout, ring: Ring) {
		this.ring = ring;
		this.taps = layout.taps;
		this.next = Atomics.load(new Int32Array(ring.header), HEADER_BLOCKS);
		this.holds = layout.holds.map((hold) => ({
			node: hold.node,
			reduction: hold.reduction,
			latest: 0,
			peak: 0,
			sum: 0,
			count: 0,
			last: 0,
		}));
		this.scratch = new Float32Array(ring.slotLength);
		this.latest = new Float32Array(this.tapValues(layout));
		this.hasLatest = false;
		this.windowBlocks = 0;
	}

	/** Takes the blocks written since the last snapshot into the window the holds reduce. */
	snapshot() {
		const ring = this.ring;
		if (!ring) return;
		const header = new Int32Array(ring.header);
		const data = new Float32Array(ring.data);
		const seq = Atomics.load(header, HEADER_BLOCKS);
		let from = this.next;
		if (seq - from > ring.blocks) {
			this.overruns += seq - ring.blocks - from;
			from = seq - ring.blocks;
		}
		const tapValues = this.latest.length;
		for (const hold of this.holds) {
			hold.latest = 0;
			hold.peak = 0;
			hold.sum = 0;
			hold.count = 0;
		}
		for (let block = from; block < seq; block++) {
			const at = (block % ring.blocks) * ring.slotLength;
			this.scratch.set(data.subarray(at, at + ring.slotLength));
			if (block === seq - 1) {
				this.latest.set(this.scratch.subarray(0, tapValues));
				this.hasLatest = true;
			}
			this.holds.forEach((hold, i) => {
				const base = tapValues + 4 * i;
				hold.latest = this.scratch[base] ?? 0;
				hold.peak = Math.max(hold.peak, this.scratch[base + 1] ?? 0);
				hold.sum += this.scratch[base + 2] ?? 0;
				hold.count += this.scratch[base + 3] ?? 0;
			});
		}
		// Blocks the worklet wrote over while this read ran were read torn.
		const now = Atomics.load(header, HEADER_BLOCKS);
		this.overruns += Math.max(0, Math.min(seq, now - ring.blocks) - from);
		this.windowBlocks = seq - from;
		this.next = seq;
	}

	hold(node: string): number {
		const hold = this.holds.find((h) => h.node === node);
		if (!hold) return 0;
		if (this.windowBlocks > 0) {
			hold.last = reduce(hold);
		}
		return hold.last;
	}

	arrayAt(node: string, handle: string): Float32Array | undefined {
		const tap = this.taps.find((t) => t.node === node && t.handle === handle);
		if (!tap) return undefined;
		if (!this.hasLatest) return new Float32Array(tap.width);
		return this.latest.slice(tap.offset, tap.offset + tap.width);
	}

	private tapValues(layout: LiveLayout): number {
		return layout.slot_len - 4 * layout.holds.length;
	}
}

function reduce(hold: Hold): number {
	switch (hold.reduction) {
		case "Latest":
			return hold.latest;
		case "Peak":
			return hold.peak;
		case "Mean":
			return hold.count === 0 ? 0 : hold.sum / hold.count;
	}
}
