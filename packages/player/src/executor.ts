import type { ColorSpace } from "$core";

import type {
	Backend,
	BlockBuffer,
	BlockStore,
	ComputeInstance,
	Encoder,
	ProgramInstance,
	StorageBuffer,
	Surface,
	Texture,
} from "./backend";
import { wordsOf } from "./blocks";
import type { CommandMemory } from "./core";
import {
	COLOUR_SPACES,
	type Command,
	decodeCommands,
	FORMATS,
	MEDIA_FLAG,
	TARGET_KIND,
} from "./generated/commands";
import type { MediaLibrary, MediaView } from "./media";

/** A plan's program as the executor draws it: its instance, and the sizes of its frame blocks. */
export type ProgramSlot = {
	readonly instance: ProgramInstance | ComputeInstance;
	readonly frameSize: number;
	readonly valuesSize: number;
};

/**
 * A frame's commands, decoded, and whether any of them does more than request
 * media: a frame that doesn't draws nothing, so it needs no encoder.
 */
export type RecordedFrame = {
	readonly memory: CommandMemory;
	readonly commands: readonly Command[];
	readonly draws: boolean;
};

/** Decodes a player core's commands for `Executor.run`. */
export function recordedFrame(memory: CommandMemory): RecordedFrame {
	const commands = decodeCommands(memory.words, memory.floats);
	return {
		memory,
		commands,
		draws: commands.some((command) => command.op !== "requestMedia"),
	};
}

/**
 * Carries out a player core's command list on a backend. Texture ids index a
 * table the executor keeps, id 0 being the transparent texture. Media requests
 * are answered by `media`, under keys prefixed with `scope`, so each plan's
 * views of a video are its own.
 */
export class Executor {
	/**
	 * Textures and buffers the commands made, which the executor destroys. The
	 * two are numbered together, and the core never uses one's id as the other's.
	 */
	private made: (StorageBuffer | Texture | undefined)[];
	/** Textures of media, which the library owns: the executor only reads them. */
	private borrowed: (Texture | undefined)[] = [];
	/** The buffers of the next draw or dispatch. */
	private bound: StorageBuffer[] = [];
	private lastTarget: number | undefined;
	/** The smallest block buffer an encode reserves: a draw at offset zero binds a whole block. */
	private floor: number;

	constructor(
		private backend: Backend,
		private programs: readonly ProgramSlot[],
		private assets: readonly string[],
		private media: MediaLibrary,
		private scope: string,
		private surface: (index: number) => Surface,
		private blocks: BlockStore,
	) {
		this.made = [];
		this.floor = Math.max(0, ...programs.map((p) => Math.max(p.frameSize, p.valuesSize)));
	}

	/** The texture of `id`: a texture the commands made, or the transparent one. */
	texture(id: number): Texture {
		const texture =
			id === 0
				? this.backend.emptyTexture
				: (this.borrowed[id] ?? (this.made[id] as Texture | undefined));
		if (!texture)
			throw new Error(`The frame draws with texture ${String(id)}, which isn't made.`);
		return texture;
	}

	/** The texture the last frame was presented to, as a texture it was copied into, if it was. */
	readback(): Texture | undefined {
		return this.lastTarget === undefined ? undefined : this.texture(this.lastTarget);
	}

	/** Frees the textures the commands made, as the core's next frame would make them again. */
	reset() {
		for (const texture of this.made) texture?.destroy();
		this.made = [];
		this.borrowed = [];
		this.lastTarget = undefined;
	}

	/**
	 * Records the commands into `encoder`, in order; `encoder` is needed when the
	 * frame draws. Media requests that wait are awaited before the commands after
	 * them. Nothing else is awaited: a frame without waits takes the samples it was
	 * signed with, so a sample decoded meanwhile can't be shown under another's
	 * signature.
	 *
	 * The frame's data is copied, and the copy is uploaded with the encoder, so the
	 * draws bind it once it's submitted: the core may be asked for another frame
	 * before then, and that frame's data must not reach this one's draws.
	 */
	async run({ memory, commands }: RecordedFrame, encoder: Encoder | undefined): Promise<void> {
		// The region is as long as the encode reserves it: a draw binds a whole block at its offset, even one the frame wrote no data for.
		const length = Math.max(wordsOf(memory.data.length), wordsOf(this.floor));
		const data = new Uint8Array(length);
		data.set(memory.data);
		const draws = commands.flatMap((c, i) => (c.op === "draw" ? [i] : []));
		const first = draws[0];
		const last = draws.at(-1);
		const reads = commands.some((c) => c.op === "draw" || c.op === "dispatch");
		const blocks = this.blocks.reserve(length);
		for (const [index, command] of commands.entries()) {
			if (command.op === "requestMedia") {
				const view = this.viewOf(command);
				if (command.flags & MEDIA_FLAG.wait) await this.media.ready(view);
				this.borrowed[command.texture] = this.media.texture(view);
			} else if (encoder) {
				this.execute(command, data, blocks, encoder, index === first, index === last);
			} else {
				throw new Error("A frame that draws was run without an encoder.");
			}
		}
		// The encoder releases the blocks it uploads once it's submitted.
		if (encoder && reads) encoder.upload(blocks, data);
		else blocks.release();
	}

	private execute(
		command: Command,
		data: Uint8Array,
		blocks: BlockBuffer,
		encoder: Encoder,
		first: boolean,
		last: boolean,
	) {
		switch (command.op) {
			case "createTexture": {
				const format = FORMATS[command.format];
				if (format === undefined)
					throw new Error(`Unknown format ${String(command.format)}.`);
				this.made[command.texture]?.destroy();
				this.made[command.texture] = this.backend.createTexture({
					width: command.width,
					height: command.height,
					format,
					levels: command.levels,
					copySource: command.copySource === 1,
					storage: command.storage === 1,
				});
				return;
			}
			case "writeArray": {
				let texture = this.made[command.texture] as Texture | undefined;
				if (texture?.width !== command.width || texture.height !== 1) {
					texture?.destroy();
					texture = this.backend.createTexture({
						width: command.width,
						height: 1,
						format: "r32float",
						levels: 1,
					});
					this.made[command.texture] = texture;
				}
				this.backend.writeTexture(
					texture,
					data.subarray(command.offset, command.offset + command.length),
				);
				return;
			}
			case "freeTexture":
				this.made[command.texture]?.destroy();
				this.made[command.texture] = undefined;
				return;
			case "writeUniforms":
				this.program(command.program).instance.writeUniforms(
					data.subarray(command.offset, command.offset + command.length),
				);
				return;
			case "draw": {
				const slot = this.program(command.program);
				if (slot.instance.kind !== "render")
					throw new Error(`Program ${String(command.program)} is a compute program.`);
				const draw = slot.instance.record(
					command.targets.map((id) => this.texture(id)),
					command.textures.map((id) => this.texture(id)),
					blocks,
					command.frame,
					command.values,
					this.bound.splice(0),
				);
				encoder.draw(draw, first, last);
				return;
			}
			case "dispatch": {
				const slot = this.program(command.program);
				if (slot.instance.kind !== "compute")
					throw new Error(`Program ${String(command.program)} is a render program.`);
				const dispatch = slot.instance.record(
					command.storage.map((id) => this.texture(id)),
					command.textures.map((id) => this.texture(id)),
					[command.groupsX, command.groupsY],
					blocks,
					command.frame,
					command.values,
					this.bound.splice(0),
				);
				encoder.dispatch(dispatch);
				return;
			}
			case "createBuffer":
				this.made[command.buffer]?.destroy();
				this.made[command.buffer] = this.backend.createBuffer?.(command.size);
				return;
			case "fillBuffer":
				encoder.fill?.(this.buffer(command.buffer), command.value);
				return;
			case "copyBuffer":
				encoder.copy?.(
					this.buffer(command.source),
					this.buffer(command.target),
					command.size,
				);
				return;
			case "bindBuffers":
				this.bound = command.buffers.map((id) => this.buffer(id));
				return;
			case "generateMips":
				encoder.generateMips(this.texture(command.texture));
				return;
			case "present": {
				const source = this.texture(command.source);
				const colorSpace: ColorSpace = COLOUR_SPACES[command.colorSpace] ?? "srgb";
				const premultiply = command.premultiply === 1;
				if (command.targetKind === TARGET_KIND.surface) {
					encoder.present(source, this.surface(command.target), {
						colorSpace,
						premultiply,
					});
					return;
				}
				this.lastTarget = command.target;
				encoder.present(source, this.texture(command.target), { colorSpace, premultiply });
				return;
			}
			case "requestMedia":
				throw new Error("A media request is run by Executor.run.");
		}
	}

	private viewOf(command: Extract<Command, { op: "requestMedia" }>): MediaView {
		const asset = this.assets[command.asset];
		if (asset === undefined) throw new Error(`Unknown asset ${String(command.asset)}.`);
		return {
			key: `${this.scope}:${String(command.texture)}`,
			asset,
			video: (command.flags & MEDIA_FLAG.video) !== 0,
			seconds: command.time,
		};
	}

	private buffer(id: number): StorageBuffer {
		const buffer = this.made[id];
		if (!buffer) throw new Error(`Buffer ${String(id)} isn't made.`);
		return buffer;
	}

	private program(index: number): ProgramSlot {
		const slot = this.programs[index];
		if (!slot)
			throw new Error(`The frame draws with program ${String(index)}, which isn't compiled.`);
		return slot;
	}
}
