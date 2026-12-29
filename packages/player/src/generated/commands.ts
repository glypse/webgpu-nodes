// Generated from packages/core/crates/player-core/src/commands.rs by its tests.
// Regenerate with `UPDATE_GENERATED=1 cargo test -p player-core`; do not edit.

/** The opcode of each command, as its first word. */
export const OP = {
	createTexture: 1,
	freeTexture: 2,
	writeUniforms: 3,
	draw: 4,
	drawSurface: 14,
	dispatch: 9,
	createBuffer: 10,
	fillBuffer: 11,
	bindBuffers: 12,
	copyBuffer: 13,
	generateMips: 5,
	present: 6,
	writeArray: 8,
	writeBuffer: 15,
	requestMedia: 7,
} as const;

export const FORMATS = [
	"rgba16float",
	"rg16float",
	"r16float",
	"rgba32float",
	"rg32float",
	"r32float",
	"rgba8unorm",
	"rgba32uint",
	"rg32uint",
	"r32uint",
	"rgba32sint",
	"rg32sint",
	"r32sint",
] as const;

export const COLOUR_SPACES = ["srgb", "display-p3"] as const;

/** The target kinds of `PRESENT`. */
export const TARGET_KIND = {
	texture: 0,
	surface: 1,
} as const;

/** The flags of `REQUEST_MEDIA`. */
export const MEDIA_FLAG = {
	video: 1,
	wait: 2,
} as const;

/** A decoded command: its op and its fields. */
export type Command =
	| {
			op: "createTexture";
			texture: number;
			width: number;
			height: number;
			format: number;
			levels: number;
			copySource: number;
			storage: number;
	  }
	| { op: "freeTexture"; texture: number }
	| { op: "writeUniforms"; program: number; offset: number; length: number }
	| {
			op: "draw";
			program: number;
			width: number;
			height: number;
			frame: number;
			values: number;
			targetCount: number;
			textureCount: number;
			targets: number[];
			textures: number[];
	  }
	| {
			op: "drawSurface";
			surface: number;
			colorSpace: number;
			premultiply: number;
			program: number;
			width: number;
			height: number;
			frame: number;
			values: number;
			textureCount: number;
			textures: number[];
	  }
	| {
			op: "dispatch";
			program: number;
			groupsX: number;
			groupsY: number;
			frame: number;
			values: number;
			storageCount: number;
			textureCount: number;
			storage: number[];
			textures: number[];
	  }
	| { op: "createBuffer"; buffer: number; size: number }
	| { op: "fillBuffer"; buffer: number; value: number }
	| { op: "bindBuffers"; count: number; buffers: number[] }
	| { op: "copyBuffer"; source: number; target: number; size: number }
	| { op: "generateMips"; texture: number }
	| {
			op: "present";
			source: number;
			target: number;
			targetKind: number;
			colorSpace: number;
			premultiply: number;
	  }
	| { op: "writeArray"; texture: number; width: number; offset: number; length: number }
	| { op: "writeBuffer"; buffer: number; offset: number; length: number }
	| { op: "requestMedia"; texture: number; asset: number; flags: number; time: number };

function wordList(words: Uint32Array, from: number, count: number): number[] {
	const list: number[] = [];
	for (let at = from; at < from + count; at++) list.push(word(words, at));
	return list;
}

function word(words: Uint32Array, at: number): number {
	const value = words[at];
	if (value === undefined) throw new RangeError(`Command word ${String(at)} is past the end`);
	return value;
}

function float(floats: Float32Array, at: number): number {
	const value = floats[at];
	if (value === undefined) throw new RangeError(`Command word ${String(at)} is past the end`);
	return value;
}

/**
 * Decodes the commands in `words` from `start` to `end`. `words` and `floats` are
 * views of one buffer, a `Uint32Array` and a `Float32Array`.
 */
export function decodeCommands(
	words: Uint32Array,
	floats: Float32Array,
	start = 0,
	end = words.length,
): Command[] {
	const commands: Command[] = [];
	let at = start;
	while (at < end) {
		const op = word(words, at);
		const length = word(words, at + 1);
		switch (op) {
			case OP.createTexture: {
				const texture = word(words, at + 2);
				const width = word(words, at + 3);
				const height = word(words, at + 4);
				const format = word(words, at + 5);
				const levels = word(words, at + 6);
				const copySource = word(words, at + 7);
				const storage = word(words, at + 8);
				commands.push({
					op: "createTexture",
					texture,
					width,
					height,
					format,
					levels,
					copySource,
					storage,
				});
				break;
			}
			case OP.freeTexture: {
				const texture = word(words, at + 2);
				commands.push({ op: "freeTexture", texture });
				break;
			}
			case OP.writeUniforms: {
				const program = word(words, at + 2);
				const offset = word(words, at + 3);
				const length = word(words, at + 4);
				commands.push({ op: "writeUniforms", program, offset, length });
				break;
			}
			case OP.draw: {
				const program = word(words, at + 2);
				const width = word(words, at + 3);
				const height = word(words, at + 4);
				const frame = word(words, at + 5);
				const values = word(words, at + 6);
				const targetCount = word(words, at + 7);
				const textureCount = word(words, at + 8);
				const targets = wordList(words, at + 9, targetCount);
				const textures = wordList(words, at + 9 + targetCount, textureCount);
				commands.push({
					op: "draw",
					program,
					width,
					height,
					frame,
					values,
					targetCount,
					textureCount,
					targets,
					textures,
				});
				break;
			}
			case OP.drawSurface: {
				const surface = word(words, at + 2);
				const colorSpace = word(words, at + 3);
				const premultiply = word(words, at + 4);
				const program = word(words, at + 5);
				const width = word(words, at + 6);
				const height = word(words, at + 7);
				const frame = word(words, at + 8);
				const values = word(words, at + 9);
				const textureCount = word(words, at + 10);
				const textures = wordList(words, at + 11, textureCount);
				commands.push({
					op: "drawSurface",
					surface,
					colorSpace,
					premultiply,
					program,
					width,
					height,
					frame,
					values,
					textureCount,
					textures,
				});
				break;
			}
			case OP.dispatch: {
				const program = word(words, at + 2);
				const groupsX = word(words, at + 3);
				const groupsY = word(words, at + 4);
				const frame = word(words, at + 5);
				const values = word(words, at + 6);
				const storageCount = word(words, at + 7);
				const textureCount = word(words, at + 8);
				const storage = wordList(words, at + 9, storageCount);
				const textures = wordList(words, at + 9 + storageCount, textureCount);
				commands.push({
					op: "dispatch",
					program,
					groupsX,
					groupsY,
					frame,
					values,
					storageCount,
					textureCount,
					storage,
					textures,
				});
				break;
			}
			case OP.createBuffer: {
				const buffer = word(words, at + 2);
				const size = word(words, at + 3);
				commands.push({ op: "createBuffer", buffer, size });
				break;
			}
			case OP.fillBuffer: {
				const buffer = word(words, at + 2);
				const value = word(words, at + 3);
				commands.push({ op: "fillBuffer", buffer, value });
				break;
			}
			case OP.bindBuffers: {
				const count = word(words, at + 2);
				const buffers = wordList(words, at + 3, count);
				commands.push({ op: "bindBuffers", count, buffers });
				break;
			}
			case OP.copyBuffer: {
				const source = word(words, at + 2);
				const target = word(words, at + 3);
				const size = word(words, at + 4);
				commands.push({ op: "copyBuffer", source, target, size });
				break;
			}
			case OP.generateMips: {
				const texture = word(words, at + 2);
				commands.push({ op: "generateMips", texture });
				break;
			}
			case OP.present: {
				const source = word(words, at + 2);
				const target = word(words, at + 3);
				const targetKind = word(words, at + 4);
				const colorSpace = word(words, at + 5);
				const premultiply = word(words, at + 6);
				commands.push({
					op: "present",
					source,
					target,
					targetKind,
					colorSpace,
					premultiply,
				});
				break;
			}
			case OP.writeArray: {
				const texture = word(words, at + 2);
				const width = word(words, at + 3);
				const offset = word(words, at + 4);
				const length = word(words, at + 5);
				commands.push({ op: "writeArray", texture, width, offset, length });
				break;
			}
			case OP.writeBuffer: {
				const buffer = word(words, at + 2);
				const offset = word(words, at + 3);
				const length = word(words, at + 4);
				commands.push({ op: "writeBuffer", buffer, offset, length });
				break;
			}
			case OP.requestMedia: {
				const texture = word(words, at + 2);
				const asset = word(words, at + 3);
				const flags = word(words, at + 4);
				const time = float(floats, at + 5);
				commands.push({ op: "requestMedia", texture, asset, flags, time });
				break;
			}
			default:
				throw new Error(`Unknown command ${String(op)} at word ${String(at)}`);
		}
		at += length;
	}
	return commands;
}
