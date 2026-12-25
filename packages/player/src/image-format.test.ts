import { describe, expect, it } from "bun:test";

import { isPlainSrgb8 } from "./image-format";

const ascii = (text: string) => Array.from(text, (c) => c.charCodeAt(0));

function chunk(type: string, data: number[]): number[] {
	const length = [
		(data.length >>> 24) & 255,
		(data.length >>> 16) & 255,
		(data.length >>> 8) & 255,
		data.length & 255,
	];
	return [...length, ...ascii(type), ...data, 0, 0, 0, 0];
}

/** A PNG's bytes up to its image data: only the chunks the check reads, with no checksums. */
function png(depth: number, ...chunks: number[][]): Blob {
	const ihdr = chunk("IHDR", [0, 0, 0, 1, 0, 0, 0, 1, depth, 6, 0, 0, 0]);
	const signature = [137, 80, 78, 71, 13, 10, 26, 10];
	return new Blob([
		new Uint8Array([...signature, ...ihdr, ...chunks.flat(), ...chunk("IDAT", [0])]),
	]);
}

/** A JPEG's bytes up to its frame header, with `precision` bits a sample and optional segments before it. */
function jpeg(precision: number, ...segments: number[][]): Blob {
	const frame = [0xff, 0xc0, 0, 8, precision, 0, 1, 0, 1];
	return new Blob([new Uint8Array([0xff, 0xd8, ...segments.flat(), ...frame])]);
}

function segment(marker: number, data: number[]): number[] {
	const length = data.length + 2;
	return [0xff, marker, length >> 8, length & 255, ...data];
}

describe("isPlainSrgb8", () => {
	it("accepts an 8-bit PNG with no colour description, or an sRGB chunk", async () => {
		expect(await isPlainSrgb8(png(8))).toBe(true);
		expect(
			await isPlainSrgb8(png(8, chunk("gAMA", [0, 1, 0xb1, 0x8f]), chunk("sRGB", [0]))),
		).toBe(true);
		expect(await isPlainSrgb8(png(1))).toBe(true);
	});

	it("refuses a 16-bit PNG, and one that describes another colour space or a gamma alone", async () => {
		expect(await isPlainSrgb8(png(16))).toBe(false);
		// Display P3's primaries (12) and sRGB's transfer (13).
		expect(await isPlainSrgb8(png(8, chunk("cICP", [12, 13, 0, 1])))).toBe(false);
		expect(await isPlainSrgb8(png(8, chunk("cICP", [1, 13, 0, 1])))).toBe(true);
		expect(await isPlainSrgb8(png(8, chunk("gAMA", [0, 1, 0xb1, 0x8f])))).toBe(false);
	});

	it("reads a JPEG's precision and the colour profile before its frame", async () => {
		expect(await isPlainSrgb8(jpeg(8))).toBe(true);
		expect(await isPlainSrgb8(jpeg(12))).toBe(false);
		const profile = (name: string) =>
			segment(0xe2, [
				...ascii("ICC_PROFILE"),
				0,
				1,
				1,
				...new Array<number>(8).fill(0),
				...ascii(name),
			]);
		expect(await isPlainSrgb8(jpeg(8, profile("sRGB IEC61966-2.1")))).toBe(true);
		expect(await isPlainSrgb8(jpeg(8, profile("Display P3")))).toBe(false);
	});

	it("accepts a WebP or a GIF, and refuses a file it doesn't know", async () => {
		const riff = [...ascii("RIFF"), 0, 0, 0, 0, ...ascii("WEBP"), ...ascii("VP8 "), 0, 0, 0, 0];
		expect(await isPlainSrgb8(new Blob([new Uint8Array(riff)]))).toBe(true);
		expect(await isPlainSrgb8(new Blob([new Uint8Array(ascii("GIF89a"))]))).toBe(true);
		expect(await isPlainSrgb8(new Blob([new Uint8Array(ascii("ftypavif"))]))).toBe(false);
		expect(await isPlainSrgb8(new Blob([]))).toBe(false);
	});
});
