import { describe, expect, it } from "bun:test";

import { GpuBlockStore } from "./blocks";
import { type EncoderTools, GpuEncoder } from "./encoder";

// The usage flags the store names, as the browser defines them.
Object.assign(globalThis, { GPUBufferUsage: { UNIFORM: 0x40, COPY_DST: 0x8 } });

type Made = { size: number; destroyed: boolean; destroy(): void };

/** A device that makes buffers and keeps them, to see which are destroyed. */
function device(made: Made[]): GPUDevice {
	return {
		limits: { maxBufferSize: 1 << 30 },
		createBuffer: ({ size }: { size: number }) => {
			const buffer: Made = {
				size,
				destroyed: false,
				destroy() {
					this.destroyed = true;
				},
			};
			made.push(buffer);
			return buffer;
		},
	} as unknown as GPUDevice;
}

describe("GpuBlockStore", () => {
	it("keeps a replaced buffer while an encode that reserved it hasn't been released", () => {
		const made: Made[] = [];
		const store = new GpuBlockStore(device(made));
		const first = store.reserve(1024);
		// Other encodes of the plan reserve larger buffers while the first one waits for media.
		store.reserve(4096);
		store.reserve(20000);
		store.reserve(50000);
		expect(made.map((b) => b.destroyed)).toEqual([false, false, false, false]);
		first.release();
		expect(made[0]?.destroyed).toBe(true);
		expect(made.slice(1).map((b) => b.destroyed)).toEqual([false, false, false]);
	});

	it("frees a replaced buffer at once when no encode holds it", () => {
		const made: Made[] = [];
		const store = new GpuBlockStore(device(made));
		const first = store.reserve(1024);
		first.release();
		store.reserve(4096);
		expect(made[0]?.destroyed).toBe(true);
		expect(made[1]?.destroyed).toBe(false);
	});

	it("reuses the current buffer for an encode that fits, holding it for each reservation", () => {
		const made: Made[] = [];
		const store = new GpuBlockStore(device(made));
		const a = store.reserve(1024);
		const b = store.reserve(512);
		expect(a).toBe(b);
		expect(made.length).toBe(1);
	});
});

describe("GpuEncoder uploads", () => {
	it("gives a replaced buffer back when the encoder is discarded without a submit", () => {
		const made: Made[] = [];
		const store = new GpuBlockStore(device(made));
		const blocks = store.reserve(1024);
		const encoder = new GpuEncoder(
			{ createCommandEncoder: () => ({}) } as unknown as GPUDevice,
			{} as EncoderTools,
			undefined,
		);
		encoder.upload(blocks, new Uint8Array(4));
		store.reserve(4096);
		expect(made[0]?.destroyed).toBe(false);
		encoder.discard();
		expect(made[0]?.destroyed).toBe(true);
	});
});
