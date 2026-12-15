// The AudioWorklet of the live input. It runs the live program on each 128-sample
// quantum of the microphone and writes the block's slot to the ring. It allocates
// nothing per block: the wasm module, the program and the ring are set up by messages.

import { LIVE_PROCESSOR, type WorkletReply, type WorkletRequest } from "./live-messages";
import { HEADER_BLOCKS, HEADER_DROPPED, type Ring } from "./ring";

type Exports = {
	memory: WebAssembly.Memory;
	buffer_alloc(length: number): number;
	buffer_free(pointer: number, length: number): void;
	load(pointer: number, length: number): number;
	input_ptr(): number;
	slot_ptr(): number;
	process(): number;
	sample_inputs(): number;
};

declare class AudioWorkletProcessor {
	readonly port: MessagePort;
	constructor();
	process(inputs: Float32Array[][], outputs: Float32Array[][]): boolean;
}
declare function registerProcessor(name: string, processor: unknown): void;
declare const currentFrame: number;

const BLOCK = 128;

class LiveProcessor extends AudioWorkletProcessor {
	private exports?: Exports;
	private ring?: Ring;
	private slotLength = 0;
	private inputPointer = 0;
	private slotPointer = 0;
	private written = 0;
	private expectedFrame: number | undefined;

	constructor() {
		super();
		this.port.onmessage = (event: MessageEvent<WorkletRequest>) => {
			this.receive(event.data);
		};
	}

	private receive(request: WorkletRequest) {
		if (request.type === "module") {
			void WebAssembly.instantiate(request.bytes, {}).then(
				({ instance }) => {
					this.exports = instance.exports as unknown as Exports;
					this.reply({ type: "ready", id: request.id });
				},
				(error: unknown) => {
					this.fail(request.id, error);
				},
			);
			return;
		}
		this.load(request);
	}

	private load(request: Extract<WorkletRequest, { type: "program" }>) {
		const exports = this.exports;
		if (!exports) {
			this.fail(request.id, new Error("the worklet has no module yet"));
			return;
		}
		const { bytes, ring } = request;
		const pointer = exports.buffer_alloc(bytes.length);
		new Uint8Array(exports.memory.buffer, pointer, bytes.length).set(bytes);
		const slotLength = exports.load(pointer, bytes.length);
		exports.buffer_free(pointer, bytes.length);
		if (slotLength < 0) {
			this.fail(request.id, new Error("the program can't be loaded"));
			return;
		}
		if (slotLength !== ring.slotLength) {
			this.fail(
				request.id,
				new Error(
					`the ring doesn't fit the program's slot: ${typeof slotLength} ${String(slotLength)} vs ${typeof ring.slotLength} ${String(ring.slotLength)}`,
				),
			);
			return;
		}
		this.ring = ring;
		this.slotLength = slotLength;
		this.inputPointer = exports.input_ptr();
		this.slotPointer = exports.slot_ptr();
		this.written = Atomics.load(new Int32Array(ring.header), HEADER_BLOCKS);
		this.reply({ type: "loaded", id: request.id });
	}

	override process(inputs: Float32Array[][]): boolean {
		const exports = this.exports;
		const ring = this.ring;
		if (!exports || !ring) return true;
		const frame = currentFrame;
		const header = new Int32Array(ring.header);
		if (this.expectedFrame !== undefined && frame > this.expectedFrame) {
			const missed = Math.round((frame - this.expectedFrame) / BLOCK);
			Atomics.add(header, HEADER_DROPPED, missed);
		}
		this.expectedFrame = frame + BLOCK;

		const input = new Float32Array(exports.memory.buffer, this.inputPointer, BLOCK);
		const mono = inputs[0]?.[0];
		if (mono) input.set(mono.subarray(0, BLOCK));
		else input.fill(0);
		exports.process();

		const slot = new Float32Array(exports.memory.buffer, this.slotPointer, this.slotLength);
		const data = new Float32Array(ring.data);
		data.set(slot, (this.written % ring.blocks) * ring.slotLength);
		this.written += 1;
		Atomics.store(header, HEADER_BLOCKS, this.written);
		return true;
	}

	private reply(message: WorkletReply) {
		this.port.postMessage(message);
	}

	private fail(id: number, error: unknown) {
		const message = error instanceof Error ? error.message : String(error);
		this.reply({ type: "error", id, message });
	}
}

registerProcessor(LIVE_PROCESSOR, LiveProcessor);
