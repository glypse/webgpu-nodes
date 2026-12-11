import { alignUp, SlotData } from "../slots";

/** Slots past this are given back once a frame needs a fraction of them. */
const SHRINK_ABOVE = 64;
const SHRINK_RATIO = 4;

/**
 * `SlotData` kept in a GPU buffer. The buffer grows while a command buffer
 * is being encoded, so draws already encoded keep the buffer they bind:
 * every buffer used in an encode gets the data when it's flushed.
 */
export class SlotBuffer {
	private data: SlotData;
	private buffer: GPUBuffer;
	private capacity = 1;
	/** Buffers this encode has used, the current one last. */
	private inUse: GPUBuffer[];
	/** Buffers given up on, kept a frame longer than their command buffers might be encoded. */
	private superseded: GPUBuffer[] = [];
	private retired: GPUBuffer[] = [];

	constructor(
		private device: GPUDevice,
		size: number,
	) {
		const stride = alignUp(size, device.limits.minUniformBufferOffsetAlignment);
		this.data = new SlotData(size, stride);
		this.buffer = this.create(this.capacity);
		this.inUse = [this.buffer];
	}

	get current(): GPUBuffer {
		return this.buffer;
	}

	private create(slots: number): GPUBuffer {
		const size = slots * this.data.stride;
		if (size > this.device.limits.maxBufferSize) {
			throw new Error("A frame draws more passes than the device has room for.");
		}
		return this.device.createBuffer({
			size,
			usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
		});
	}

	/** Start a new encode: its slots start over. */
	begin() {
		for (const buffer of this.retired) buffer.destroy();
		this.retired = this.superseded;
		this.superseded = [];
		const last = this.data.length;
		if (this.capacity > SHRINK_ABOVE && last * SHRINK_RATIO < this.capacity) {
			this.capacity = Math.max(1, last * 2);
			this.buffer = this.create(this.capacity);
		}
		this.superseded.push(...this.inUse.filter((b) => b !== this.buffer));
		this.inUse = [this.buffer];
		this.data.reset();
	}

	/** The offset of a slot holding `data`. */
	add(data: ArrayBufferView): number {
		const offset = this.data.add(data);
		if (this.data.length > this.capacity) {
			this.capacity *= 2;
			this.buffer = this.create(this.capacity);
			this.inUse.push(this.buffer);
		}
		return offset;
	}

	/** Write the slots to the GPU; call once the encode's draws are all recorded. */
	flush() {
		const used = this.data.used;
		if (used.length === 0) return;
		for (const buffer of this.inUse) {
			this.device.queue.writeBuffer(buffer, 0, used, 0, Math.min(used.length, buffer.size));
		}
	}

	destroy() {
		for (const buffer of [...this.inUse, ...this.superseded, ...this.retired]) buffer.destroy();
		this.inUse = [];
		this.superseded = [];
		this.retired = [];
	}
}
