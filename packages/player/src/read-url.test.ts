import { afterEach, describe, expect, test } from "bun:test";

import { readUrl } from "./read-url";

const realFetch = globalThis.fetch;

afterEach(() => {
	globalThis.fetch = realFetch;
});

/** Replaces `fetch` with one that answers every request with `respond`, and returns the URLs asked for. */
function stubFetch(respond: () => Response): string[] {
	const requested: string[] = [];
	globalThis.fetch = Object.assign(
		(input: string | URL | Request) => {
			requested.push(
				typeof input === "string" ? input : input instanceof URL ? input.href : input.url,
			);
			return Promise.resolve(respond());
		},
		{ preconnect: () => undefined },
	);
	return requested;
}

async function bytesOf(blob: Blob): Promise<number[]> {
	return [...new Uint8Array(await blob.arrayBuffer())];
}

describe("readUrl", () => {
	test("decodes a base64 data: URL without fetching it", async () => {
		const requested = stubFetch(() => new Response("unused"));
		const blob = await readUrl("data:application/octet-stream;base64,AAECfw==");
		expect(await bytesOf(blob)).toEqual([0, 1, 2, 127]);
		expect(blob.type).toBe("application/octet-stream");
		expect(requested).toEqual([]);
	});

	test("decodes a percent-encoded data: URL, bytes that aren't UTF-8 included", async () => {
		const requested = stubFetch(() => new Response("unused"));
		const blob = await readUrl("data:image/png,%89PNG%0a%ff,x%2");
		expect(await bytesOf(blob)).toEqual([
			0x89, 0x50, 0x4e, 0x47, 0x0a, 0xff, 0x2c, 0x78, 0x25, 0x32,
		]);
		expect(blob.type).toBe("image/png");
		expect(requested).toEqual([]);
	});

	test("reads an unescaped non-ASCII character as its UTF-8 bytes", async () => {
		const blob = await readUrl("data:,é");
		expect(await bytesOf(blob)).toEqual([0xc3, 0xa9]);
	});

	test("fetches any other URL, and rejects a failed response", async () => {
		const requested = stubFetch(() => new Response("body", { status: 404 }));
		const outcome = await readUrl("https://example.test/project.bin").then(
			() => "read",
			(error: unknown) => (error instanceof Error ? error.message : ""),
		);
		expect(outcome).toBe("https://example.test/project.bin isn't served (HTTP 404).");
		expect(requested).toEqual(["https://example.test/project.bin"]);
	});
});
