/** How many bytes from the start of a file the checks read: the headers a profile or a precision sits in. */
const HEADER_BYTES = 1 << 20;

const PNG_SIGNATURE = [137, 80, 78, 71, 13, 10, 26, 10];

function ascii(bytes: Uint8Array, start: number, length: number): string {
	return String.fromCharCode(...bytes.subarray(start, start + length));
}

/** Whether an ICC profile is sRGB's, by the name it carries; any other, or none that's readable, is not. */
function isSrgbProfile(profile: Uint8Array): boolean {
	return ascii(profile, 0, Math.min(profile.length, 1024)).includes("sRGB");
}

async function inflate(bytes: Uint8Array<ArrayBuffer>): Promise<Uint8Array | undefined> {
	try {
		const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("deflate"));
		return new Uint8Array(await new Response(stream).arrayBuffer());
	} catch {
		return undefined;
	}
}

/** A PNG's chunks up to its first image data, each with its type and bytes. */
function* pngChunks(bytes: Uint8Array): Generator<{ type: string; data: Uint8Array }> {
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	let at = PNG_SIGNATURE.length;
	while (at + 8 <= bytes.length) {
		const length = view.getUint32(at);
		const type = ascii(bytes, at + 4, 4);
		if (type === "IDAT") return;
		yield { type, data: bytes.subarray(at + 8, at + 8 + length) };
		at += 12 + length;
	}
}

async function plainPng(bytes: Uint8Array<ArrayBuffer>): Promise<boolean> {
	let described = false;
	for (const { type, data } of pngChunks(bytes)) {
		switch (type) {
			case "IHDR":
				// Palette images (colour type 3) have 8 bit entries whatever their index depth.
				if ((data[8] ?? 0) > 8) return false;
				break;
			case "sRGB":
				return true;
			case "iCCP": {
				// A name, a NUL, the compression method, then the deflated profile.
				const start = data.indexOf(0) + 2;
				const profile = start > 1 ? await inflate(data.slice(start)) : undefined;
				return profile !== undefined && isSrgbProfile(profile);
			}
			case "cICP":
				// Primaries 1 are BT.709's, which sRGB shares; a transfer of 13 is sRGB's.
				return data[0] === 1 && data[1] === 13;
			case "cHRM":
			case "gAMA":
				described = true;
				break;
		}
	}
	return !described;
}

function plainJpeg(bytes: Uint8Array<ArrayBuffer>): boolean {
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	let at = 2;
	let profile: boolean | undefined;
	while (at + 4 <= bytes.length) {
		if (bytes[at] !== 0xff) return false;
		const marker = bytes[at + 1] ?? 0;
		if (marker === 0xff) {
			at += 1;
			continue;
		}
		const length = view.getUint16(at + 2);
		if (marker === 0xe2 && ascii(bytes, at + 4, 11) === "ICC_PROFILE") {
			profile = isSrgbProfile(bytes.subarray(at + 18, at + 2 + length));
		}
		// The frame headers, but not the tables (C4, C8, CC) between them.
		if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
			return (bytes[at + 4] ?? 0) === 8 && profile !== false;
		}
		at += 2 + length;
	}
	return false;
}

function plainWebp(bytes: Uint8Array<ArrayBuffer>): boolean {
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	let at = 12;
	while (at + 8 <= bytes.length) {
		const type = ascii(bytes, at, 4);
		const length = view.getUint32(at + 4, true);
		if (type === "ICCP") return isSrgbProfile(bytes.subarray(at + 8, at + 8 + length));
		at += 8 + length + (length & 1);
	}
	return true;
}

/**
 * Whether a file's picture is 8 bits a channel in the sRGB colour space, as its texture can hold it
 * as bytes and read it through an sRGB view. A PNG, JPEG, WebP or GIF without a colour profile
 * of another space, as far as its first megabyte tells; a deeper or wider picture, or a format
 * not checked here, is not. A file that isn't readable counts as not, which keeps its wider texture.
 */
export async function isPlainSrgb8(file: Blob): Promise<boolean> {
	const bytes = new Uint8Array(await file.slice(0, HEADER_BYTES).arrayBuffer());
	if (PNG_SIGNATURE.every((byte, i) => bytes[i] === byte)) return plainPng(bytes);
	if (bytes[0] === 0xff && bytes[1] === 0xd8) return plainJpeg(bytes);
	if (ascii(bytes, 0, 4) === "RIFF" && ascii(bytes, 8, 4) === "WEBP") return plainWebp(bytes);
	return ascii(bytes, 0, 3) === "GIF";
}
