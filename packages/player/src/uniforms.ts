import type { UniformBlock } from "$core";

export type BlockValue = number | readonly number[];

type Views = { floats: Float32Array; uints: Uint32Array; ints: Int32Array };

/** A buffer's views, made once: a block is packed every frame. */
const viewsOf = new WeakMap<ArrayBuffer, Views>();

function viewsFor(target: ArrayBuffer): Views {
	let views = viewsOf.get(target);
	if (!views) {
		views = {
			floats: new Float32Array(target),
			uints: new Uint32Array(target),
			ints: new Int32Array(target),
		};
		viewsOf.set(target, views);
	}
	return views;
}

/** Write `values` into `target` at the offsets `block` lays out; fields without a value stay as they are. */
export function packBlock(
	block: UniformBlock,
	values: Readonly<Record<string, BlockValue>>,
	target: ArrayBuffer = new ArrayBuffer(block.size),
): ArrayBuffer {
	const { floats, uints, ints } = viewsFor(target);
	// Over the values rather than the fields: an update writes a few of many.
	for (const name in values) {
		if (!Object.hasOwn(block.fields, name)) continue;
		const field = block.fields[name];
		if (field === undefined) continue;
		const value = values[name];
		if (value === undefined) continue;
		const view = field.scalar === "u32" ? uints : field.scalar === "i32" ? ints : floats;
		const start = field.offset / 4;
		for (let i = 0; i < field.components; i++) {
			view[start + i] = typeof value === "number" ? (i === 0 ? value : 0) : (value[i] ?? 0);
		}
	}
	return target;
}
