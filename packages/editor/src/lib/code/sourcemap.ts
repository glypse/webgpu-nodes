/**
 * Maps a line of generated code back to the line of its source, from a version 3
 * source map. Only the mappings the lookup needs are decoded: the first segment
 * on each line that names a source line.
 */

const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/** Decodes the base64 VLQ values of one segment. */
function decodeSegment(segment: string): number[] {
	const values: number[] = [];
	let value = 0;
	let shift = 0;
	for (const char of segment) {
		const digit = BASE64.indexOf(char);
		if (digit < 0) throw new Error(`The source map holds an invalid character: ${char}.`);
		value += (digit & 31) << shift;
		if (digit & 32) {
			shift += 5;
		} else {
			const negative = value & 1;
			values.push(negative ? -(value >> 1) : value >> 1);
			value = 0;
			shift = 0;
		}
	}
	return values;
}

/**
 * For each generated line (zero-based), the source line (zero-based) its first
 * mapped segment names, or `undefined` for a line with no mapping.
 */
export function sourceLines(map: string): (number | undefined)[] {
	const parsed = JSON.parse(map) as { mappings: string };
	const lines: (number | undefined)[] = [];
	let sourceLine = 0;
	for (const generated of parsed.mappings.split(";")) {
		let found: number | undefined;
		for (const segment of generated.split(",")) {
			if (segment === "") continue;
			const values = decodeSegment(segment);
			// Fields: generated column, source index, source line, source column.
			if (values.length >= 4) {
				sourceLine += values[2] ?? 0;
				found ??= sourceLine;
			}
		}
		lines.push(found);
	}
	return lines;
}
