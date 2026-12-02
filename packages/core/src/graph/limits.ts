import * as v from "valibot";

import { MAX_ID_LENGTH, MAX_LABEL_LENGTH, MAX_LIST_LENGTH } from "../wasm/static";

/** A number JSON can write back: `1e999` parses to `Infinity`, which saves as `null`. */
export const FiniteSchema = v.pipe(v.number(), v.finite());

export const IdSchema = v.pipe(v.string(), v.maxLength(MAX_ID_LENGTH));

export const LabelSchema = v.pipe(v.string(), v.maxLength(MAX_LABEL_LENGTH));

/** A list of `item`s no longer than `MAX_LIST_LENGTH`. */
export function listOf<T extends v.GenericSchema>(item: T) {
	return v.pipe(v.array(item), v.maxLength(MAX_LIST_LENGTH));
}
