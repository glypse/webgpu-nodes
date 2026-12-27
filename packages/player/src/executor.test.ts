import { describe, expect, it } from "bun:test";

import type {
	Backend,
	BlockBuffer,
	BlockStore,
	ComputeInstance,
	Encoder,
	Texture,
} from "./backend";
import { Executor, type ProgramSlot, type RecordedFrame } from "./executor";
import type { Command } from "./generated/commands";
import type { MediaLibrary } from "./media";

const transparent = { width: 1, height: 1, destroy: () => undefined } as Texture;

/** A backend with only what a compute dispatch reads: the transparent texture. */
const backend = { emptyTexture: transparent } as unknown as Backend;

/** A block store that hands out buffers of the size asked for, recording each reservation. */
function blockStore(reserved: number[]): BlockStore {
	return {
		reserve(size: number): BlockBuffer {
			reserved.push(size);
			return { size, release: () => undefined };
		},
		destroy: () => undefined,
	};
}

function dispatchInstance(): ComputeInstance {
	const record = (
		_storage: readonly Texture[],
		_textures: readonly Texture[],
		groups: readonly [number, number],
		_blocks: BlockBuffer,
		frame: number,
		values: number,
	) => ({ groups, frame, values });
	return {
		kind: "compute",
		writeUniforms: () => undefined,
		record,
		destroy: () => undefined,
	} as unknown as ComputeInstance;
}

/** An encoder that records what it's asked to upload, and nothing else. */
function recordingEncoder(uploads: { size: number; bytes: number[] }[]): Encoder {
	return {
		draw: () => undefined,
		drawSurface: () => undefined,
		dispatch: () => undefined,
		generateMips: () => undefined,
		present: () => undefined,
		upload: (blocks: BlockBuffer, bytes: Uint8Array) => {
			uploads.push({ size: blocks.size, bytes: [...bytes] });
		},
		discard: () => undefined,
	};
}

const dispatch: Command = {
	op: "dispatch",
	program: 0,
	groupsX: 1,
	groupsY: 1,
	frame: 0,
	values: 0,
	storageCount: 1,
	textureCount: 0,
	storage: [0],
	textures: [],
};

function frameOf(commands: Command[], data: number[]): RecordedFrame {
	return {
		memory: {
			words: new Uint32Array(0),
			floats: new Float32Array(0),
			data: new Uint8Array(data),
		},
		commands,
		draws: commands.some((c) => c.op !== "requestMedia"),
	};
}

function executorWith(reserved: number[]): Executor {
	const slot: ProgramSlot = {
		instance: dispatchInstance(),
		frameSize: 4,
		valuesSize: 0,
	};
	return new Executor(
		backend,
		[slot],
		[],
		{} as unknown as MediaLibrary,
		"test",
		() => {
			throw new Error("no surface");
		},
		blockStore(reserved),
	);
}

/** A draw of program 0 into no targets, reading no textures. */
const draw: Command = {
	op: "draw",
	program: 0,
	width: 1,
	height: 1,
	frame: 0,
	values: 0,
	targetCount: 0,
	textureCount: 0,
	targets: [],
	textures: [],
};

/** An executor with one render program, whose link is `linked` and whose `ready` is `ready`. */
function renderExecutor(slot: Partial<ProgramSlot>): Executor {
	const instance = {
		kind: "render",
		writeUniforms: () => undefined,
		record: () => ({}),
		destroy: () => undefined,
	} as unknown as ProgramSlot["instance"];
	return new Executor(
		backend,
		[{ instance, frameSize: 4, valuesSize: 0, ...slot }],
		[],
		{} as unknown as MediaLibrary,
		"test",
		() => {
			throw new Error("no surface");
		},
		blockStore([]),
	);
}

describe("Executor.run's waits", () => {
	it("with every program linked, records its draws before run returns, with no await", () => {
		const drawn: string[] = [];
		const executor = renderExecutor({
			linked: () => true,
			ready: () => Promise.reject(new Error("awaited")),
		});
		const encoder = { ...recordingEncoder([]), draw: () => void drawn.push("draw") };
		void executor.run(frameOf([draw], [0, 0, 0, 0]), encoder);
		expect(drawn).toEqual(["draw"]);
	});

	it("a program that isn't linked is awaited before any of its frame's draws are recorded", async () => {
		const drawn: string[] = [];
		let linked = false;
		const executor = renderExecutor({
			linked: () => linked,
			ready: () => {
				linked = true;
				return Promise.resolve();
			},
		});
		const encoder = { ...recordingEncoder([]), draw: () => void drawn.push("draw") };
		const done = executor.run(frameOf([draw], [0, 0, 0, 0]), encoder);
		expect(drawn).toEqual([]);
		await done;
		expect(drawn).toEqual(["draw"]);
	});
});

describe("Executor.run", () => {
	it("uploads a frame whose only work is a dispatch, before it's submitted", async () => {
		const uploads: { size: number; bytes: number[] }[] = [];
		const reserved: number[] = [];
		const executor = executorWith(reserved);
		await executor.run(
			frameOf([dispatch], [1, 2, 3, 4, 5, 6, 7, 8]),
			recordingEncoder(uploads),
		);
		expect(uploads.length).toBe(1);
		expect(uploads[0]?.bytes).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);
		expect(uploads[0]?.size).toBeGreaterThanOrEqual(8);
	});

	it("uploads a region as long as the encode reserved, which covers a whole block the frame didn't write", async () => {
		const uploads: { size: number; bytes: number[] }[] = [];
		const reserved: number[] = [];
		const executor = executorWith(reserved);
		await executor.run(frameOf([dispatch], [1, 2, 3, 4]), recordingEncoder(uploads));
		// The program's frame block is 4 bytes and its values none: the floor is the frame block.
		expect(reserved).toEqual([4]);
		expect(uploads[0]?.bytes.length).toBe(4);
	});

	it("releases the blocks of a frame it doesn't upload", async () => {
		const released: number[] = [];
		const store = {
			reserve: (size: number): BlockBuffer => ({
				size,
				release: () => released.push(size),
			}),
			destroy: () => undefined,
		};
		const noEncoder = new Executor(
			backend,
			[{ instance: dispatchInstance(), frameSize: 4, valuesSize: 0 }],
			[],
			{} as unknown as MediaLibrary,
			"test",
			() => {
				throw new Error("no surface");
			},
			store,
		);
		await noEncoder.run(frameOf([], [1, 2, 3, 4]), undefined);
		expect(released).toEqual([4]);
	});

	it("releases the blocks of a frame whose commands throw", async () => {
		const released: number[] = [];
		const store = {
			reserve: (size: number): BlockBuffer => ({
				size,
				release: () => released.push(size),
			}),
			destroy: () => undefined,
		};
		const executor = new Executor(
			backend,
			[{ instance: dispatchInstance(), frameSize: 4, valuesSize: 0 }],
			[],
			{} as unknown as MediaLibrary,
			"test",
			() => {
				throw new Error("no surface");
			},
			store,
		);
		// Texture 7 was never made, so recording the dispatch throws.
		const missing: Command = { ...dispatch, storage: [7] };
		await expect(
			executor.run(frameOf([missing], [1, 2, 3, 4]), recordingEncoder([])),
		).rejects.toThrow("texture 7");
		expect(released).toEqual([4]);
	});
});
