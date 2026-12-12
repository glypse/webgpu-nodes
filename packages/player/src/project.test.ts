import { describe, expect, test } from "bun:test";

import { readProjectBytes } from "./project";

const PAYLOAD = new TextEncoder().encode("rndr and meta sections, repeated ".repeat(40));

async function deflateRaw(bytes: Uint8Array): Promise<Uint8Array> {
	const compressed = new Blob([new Uint8Array(bytes)])
		.stream()
		.pipeThrough(new CompressionStream("deflate-raw"));
	return new Uint8Array(await new Response(compressed).arrayBuffer());
}

describe("readProjectBytes", () => {
	test("inflates a file that starts with the WGNZ magic", async () => {
		const compressed = await deflateRaw(PAYLOAD);
		const file = new Uint8Array([...new TextEncoder().encode("WGNZ"), ...compressed]);
		expect(await readProjectBytes(file)).toEqual(PAYLOAD);
	});

	test("returns an uncompressed file as it is", async () => {
		const file = new Uint8Array([...new TextEncoder().encode("PLAN"), ...PAYLOAD]);
		expect(await readProjectBytes(file)).toEqual(file);
	});
});
