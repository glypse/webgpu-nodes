/** `value` rounded up to a multiple of `alignment`. */
export function alignUp(value: number, alignment: number): number {
	return Math.ceil(value / alignment) * alignment;
}

/**
 * The copies of a uniform block that draws of one command buffer read, one
 * per slot, `stride` bytes apart so a draw can bind one with a dynamic
 * offset. Writes through the queue all land before the command buffer, so
 * a block can't be rewritten between draws: each draw gets a slot.
 */
export class SlotData {
	private bytes: Uint8Array;
	private count = 0;

	constructor(
		readonly size: number,
		readonly stride: number,
	) {
		this.bytes = new Uint8Array(stride);
	}

	/** The slots in use. */
	get length(): number {
		return this.count;
	}

	/** The bytes of the slots in use. */
	get used(): Uint8Array {
		return this.bytes.subarray(0, this.count * this.stride);
	}

	/** The offset of a slot holding `data`: the last one's when it holds the same. */
	add(data: ArrayBufferView): number {
		const block = new Uint8Array(data.buffer, data.byteOffset, this.size);
		const last = (this.count - 1) * this.stride;
		if (this.count > 0 && sameBytes(this.bytes, last, block)) return last;
		const offset = this.count * this.stride;
		if (offset + this.stride > this.bytes.length) {
			const grown = new Uint8Array(Math.max(this.bytes.length * 2, offset + this.stride));
			grown.set(this.bytes);
			this.bytes = grown;
		}
		this.bytes.set(block, offset);
		this.count++;
		return offset;
	}

	reset() {
		this.count = 0;
	}
}

function sameBytes(bytes: Uint8Array, offset: number, block: Uint8Array): boolean {
	for (let i = 0; i < block.length; i++) if (bytes[offset + i] !== block[i]) return false;
	return true;
}
