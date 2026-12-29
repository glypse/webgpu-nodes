import type { ColorSpace } from "$core";

import type {
	Backend,
	BlockBuffer,
	BlockStore,
	ComputeInstance,
	DirectShader,
	Encoder,
	PresentOptions,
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
	/** The program's direct variant for `options`, compiled when first asked; for the pass a direct frame draws. */
	readonly direct?: (options: PresentOptions) => Promise<DirectShader>;
	/** The direct variant for `options` when it's compiled already, without waiting. */
	readonly directNow?: (options: PresentOptions) => DirectShader | undefined;
	/** Whether the program is linked, so a frame can draw it without waiting. */
	readonly linked?: () => boolean;
	/** Links the program, for the frames that draw it: a program compiled without its pipeline waits here. */
	readonly ready?: () => Promise<void>;
};

/** The buffers a draw binds when none were bound: shared, never written. */
const NO_BUFFERS: readonly StorageBuffer[] = [];

/** A command that draws: into textures, or straight into a surface. */
function isDraw(command: Command): boolean {
	return command.op === "draw" || command.op === "drawSurface";
}

/** The key a direct variant is kept under: its program and what it's encoded for. */
function directKey(program: number, colorSpace: number, premultiply: number): string {
	return `${String(program)}|${String(colorSpace)}|${String(premultiply)}`;
}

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
	/** The buffers of the next draw or dispatch, which that draw takes. */
	private bound: readonly StorageBuffer[] = NO_BUFFERS;
	private lastTarget: number | undefined;
	/** The direct variants the frame's surface draws use, by `directKey`, loaded before it. */
	private directs = new Map<string, DirectShader>();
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

	/** The textures of `ids`, in order, as a new array. */
	private textures(ids: readonly number[]): Texture[] {
		const textures: Texture[] = [];
		for (const id of ids) textures.push(this.texture(id));
		return textures;
	}

	/** The buffers the next draw or dispatch binds, which it takes: the bound ones are cleared. */
	private takeBound(): readonly StorageBuffer[] {
		const bound = this.bound;
		this.bound = NO_BUFFERS;
		return bound;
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
	 * frame draws. A frame waits only for what it needs that isn't ready yet: a direct
	 * variant or a program still linking, awaited before any command is recorded, and
	 * media requests that wait, awaited before the commands after them. A frame with
	 * everything ready records and encodes without an await, in the task that runs it.
	 * A sample decoded meanwhile can't be shown under another's signature, as the frame
	 * takes the samples it was signed with.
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
		// The first and last draws, and whether any command reads, found without making lists.
		let first = -1;
		let last = -1;
		let reads = false;
		let index = 0;
		for (const command of commands) {
			if (isDraw(command)) {
				if (first < 0) first = index;
				last = index;
				reads = true;
			} else if (command.op === "dispatch") reads = true;
			index++;
		}
		// Variants still compiling let the core's memory be recorded over, so the copy above is what they read.
		const waits: Promise<unknown>[] = [];
		for (const command of commands) {
			if (command.op === "drawSurface") {
				const direct = this.loadDirect(command);
				if (direct instanceof Promise) waits.push(direct);
			} else if (command.op === "draw") {
				const slot = this.program(command.program);
				if (slot.linked && !slot.linked()) waits.push(slot.ready?.() ?? Promise.resolve());
			}
		}
		if (waits.length > 0) await Promise.all(waits);
		const blocks = this.blocks.reserve(length);
		try {
			index = 0;
			for (const command of commands) {
				if (command.op === "requestMedia") {
					const view = this.viewOf(command);
					if (command.flags & MEDIA_FLAG.wait) await this.media.ready(view);
					this.borrowed[command.texture] = this.media.texture(view);
				} else if (encoder) {
					this.execute(command, data, blocks, encoder, index === first, index === last);
				} else {
					throw new Error("A frame that draws was run without an encoder.");
				}
				index++;
			}
		} catch (error) {
			// Nothing was handed to the encoder yet, which would have released them.
			blocks.release();
			throw error;
		}
		// The encoder releases the blocks it uploads once it's submitted.
		if (encoder && reads) encoder.upload(blocks, data);
		else blocks.release();
	}

	/**
	 * The direct variant `command` draws with: loaded already, or known without waiting, or else
	 * a promise of it, compiled when first asked.
	 */
	private loadDirect(
		command: Extract<Command, { op: "drawSurface" }>,
	): DirectShader | Promise<DirectShader> {
		const key = directKey(command.program, command.colorSpace, command.premultiply);
		const known = this.directs.get(key);
		if (known) return known;
		const slot = this.program(command.program);
		if (!slot.direct)
			throw new Error(`Program ${String(command.program)} has no direct variant.`);
		const options: PresentOptions = {
			colorSpace: COLOUR_SPACES[command.colorSpace] ?? "srgb",
			premultiply: command.premultiply === 1,
		};
		const now = slot.directNow?.(options);
		if (now) {
			this.directs.set(key, now);
			return now;
		}
		return slot.direct(options).then((direct) => {
			this.directs.set(key, direct);
			return direct;
		});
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
					this.textures(command.targets),
					this.textures(command.textures),
					blocks,
					command.frame,
					command.values,
					this.takeBound(),
				);
				encoder.draw(draw, first, last);
				return;
			}
			case "drawSurface": {
				const slot = this.program(command.program);
				if (slot.instance.kind !== "render")
					throw new Error(`Program ${String(command.program)} is a compute program.`);
				const direct = this.directs.get(
					directKey(command.program, command.colorSpace, command.premultiply),
				);
				if (!direct) throw new Error("A direct variant was drawn before it was loaded.");
				const draw = slot.instance.recordDirect(
					direct,
					this.textures(command.textures),
					blocks,
					command.frame,
					command.values,
					this.takeBound(),
				);
				encoder.drawSurface(draw, this.surface(command.surface), first, last);
				return;
			}
			case "dispatch": {
				const slot = this.program(command.program);
				if (slot.instance.kind !== "compute")
					throw new Error(`Program ${String(command.program)} is a render program.`);
				const dispatch = slot.instance.record(
					this.textures(command.storage),
					this.textures(command.textures),
					[command.groupsX, command.groupsY],
					blocks,
					command.frame,
					command.values,
					this.takeBound(),
				);
				encoder.dispatch(dispatch);
				return;
			}
			case "createBuffer":
				this.made[command.buffer]?.destroy();
				this.made[command.buffer] = this.backend.createBuffer?.(command.size);
				return;
			case "writeBuffer":
				this.backend.writeBuffer?.(
					this.buffer(command.buffer),
					data.subarray(command.offset, command.offset + command.length),
				);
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
