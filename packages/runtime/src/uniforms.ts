import type { UniformBlock } from "$core";

export type BlockValue = number | readonly number[];

/** Write `values` into `target` at the offsets `block` lays out; fields without a value stay as they are. */
export function packBlock(
	block: UniformBlock,
	values: Readonly<Record<string, BlockValue>>,
	target: ArrayBuffer = new ArrayBuffer(block.size),
): ArrayBuffer {
	const floats = new Float32Array(target);
	const uints = new Uint32Array(target);
	const ints = new Int32Array(target);
	// Over the values rather than the fields: an update writes a few of many.
	for (const [name, value] of Object.entries(values)) {
		if (!Object.hasOwn(block.fields, name)) continue;
		const field = block.fields[name];
		if (field === undefined) continue;
		const view = field.scalar === "u32" ? uints : field.scalar === "i32" ? ints : floats;
		const start = field.offset / 4;
		for (let i = 0; i < field.components; i++) {
			view[start + i] = typeof value === "number" ? (i === 0 ? value : 0) : (value[i] ?? 0);
		}
	}
	return target;
}
