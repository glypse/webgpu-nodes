import type { BlockBuffer, BlockStore } from "../backend";
import { regionCapacity } from "../blocks";

/**
 * A block buffer of WebGPU: the one an encode's draws bind at their offsets. It
 * is held by each encode that reserved it, until that encode is released.
 */
export class GpuBlockBuffer implements BlockBuffer {
	/** Encodes that reserved it and haven't been released. */
	private holds = 0;
	/** Set once a larger or smaller buffer has taken its place. */
	private replaced = false;

	constructor(
		readonly native: GPUBuffer,
		readonly size: number,
		private store: GpuBlockStore,
	) {}

	hold(): this {
		this.holds++;
		return this;
	}

	release() {
		this.holds--;
		if (this.holds === 0 && this.replaced) this.store.free(this);
	}

	/** Called when the store makes another buffer: this one is freed once no encode holds it. */
	replace(): void {
		this.replaced = true;
		if (this.holds === 0) this.store.free(this);
		else this.store.keep(this);
	}
}

/**
 * The block buffer of a compiled plan. Encodes of a plan can overlap (one waits
 * for media while another reserves), so a buffer that's replaced is kept until
 * every encode that reserved it has been released: an encode that's still
 * recording keeps the buffer it reserved, and its submit still binds it.
 */
export class GpuBlockStore implements BlockStore {
	private current: GpuBlockBuffer | undefined;
	/** Replaced buffers that an encode still holds. */
	private kept = new Set<GpuBlockBuffer>();

	constructor(private device: GPUDevice) {}

	reserve(size: number): GpuBlockBuffer {
		const capacity = regionCapacity(this.current?.size ?? 0, size);
		let current = this.current;
		if (capacity !== current?.size) {
			if (capacity > this.device.limits.maxBufferSize) {
				throw new Error("A frame draws more passes than the device has room for.");
			}
			const made = new GpuBlockBuffer(
				this.device.createBuffer({
					size: capacity,
					usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
				}),
				capacity,
				this,
			);
			current?.replace();
			this.current = made;
			current = made;
		}
		// Held before anything else can replace it: the caller releases it.
		return current.hold();
	}

	/** Frees a replaced buffer no encode holds any more. */
	free(buffer: GpuBlockBuffer) {
		this.kept.delete(buffer);
		buffer.native.destroy();
	}

	/** Keeps a replaced buffer an encode holds, until `free`. */
	keep(buffer: GpuBlockBuffer) {
		this.kept.add(buffer);
	}

	destroy() {
		for (const buffer of this.kept) buffer.native.destroy();
		this.kept.clear();
		this.current?.native.destroy();
		this.current = undefined;
	}
}
