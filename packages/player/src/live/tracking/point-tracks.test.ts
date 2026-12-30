import { describe, expect, test } from "bun:test";

import { People, TRACKING_SETS } from "./people";
import { type FileModels, loadPoints, PointTracks, setLength } from "./point-tracks";
import type { Face, Hand, Landmark, Picture } from "./points";

const MODELS: FileModels = { hands: true, body: true, face: true, quality: "lite" };

/** A seeded generator in [0, 1), so that every run reads the same points. */
function prng(seed: number): () => number {
	let state = seed >>> 0;
	return () => {
		state = (state + 0x6d2b79f5) >>> 0;
		let t = state;
		t = Math.imul(t ^ (t >>> 15), t | 1);
		t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
		return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
	};
}

/** `count` points around (`cx`, `cy`), each a little off, as a real track's are. */
function cloud(count: number, cx: number, cy: number, rand: () => number): Landmark[] {
	return Array.from({ length: count }, (_, p) => ({
		x: cx + (rand() - 0.5) * 0.01 + p * 0.0005,
		y: cy + (rand() - 0.5) * 0.01,
		z: (rand() - 0.5) * 0.02,
		visibility: 0.5 + rand() * 0.5,
	}));
}

function hand(handedness: "Left" | "Right", cx: number, cy: number, rand: () => number): Hand {
	return {
		handedness,
		score: 0.9,
		landmarks: cloud(21, cx, cy, rand),
		worldLandmarks: cloud(21, 0, 0, rand),
	};
}

function face(cx: number, cy: number, rand: () => number): Face {
	return {
		landmarks: cloud(478, cx, cy, rand),
		blendshapes: Array.from({ length: 52 }, () => rand()),
	};
}

/** The picture of frame `frame`: two people, with gaps in each one's body and hands. */
function pictureOf(frame: number, rand: () => number): Picture {
	return {
		bodies: [
			...(frame >= 10 && frame < 15
				? []
				: [
						{
							landmarks: cloud(33, 0.25, 0.5, rand),
							worldLandmarks: cloud(33, 0, 0, rand),
						},
					]),
			...(frame % 7 === 3
				? []
				: [
						{
							landmarks: cloud(33, 0.75, 0.5, rand),
							worldLandmarks: cloud(33, 0, 0, rand),
						},
					]),
		],
		hands: [
			...(frame % 4 === 0 ? [] : [hand("Left", 0.25, 0.7, rand)]),
			...(frame % 5 === 0 ? [] : [hand("Right", 0.75, 0.7, rand)]),
		],
		faces: frame % 3 === 0 ? [] : [face(0.25, 0.3, rand)],
	};
}

/** The picture the points were made from: the size and duration a file's points carry. */
const PICTURE = { width: 64, height: 48, duration: 2 };

/** Points of `frames` pictures, one every 1/30 s, recorded as a file's analysis records them. */
function recorded(frames: number, seed: number, people = 2): PointTracks {
	const rand = prng(seed);
	const points = new PointTracks(people, MODELS);
	points.setMedia(PICTURE);
	const state = new People(people);
	for (let frame = 0; frame < frames; frame++) {
		const time = frame / 30;
		state.update(pictureOf(frame, rand), time, { mirror: false, smoothing: 0 });
		points.record(time, state);
		points.cover(time + 1 / 30);
	}
	return points;
}

/** The numbers of a read, as their bits, so that equal reads compare equal, NaN included. */
function bitsOf(values: Float32Array): number[] {
	return Array.from(new Uint32Array(values.buffer, values.byteOffset, values.length));
}

/** Reads every set of every person at `seconds`, as bits. */
function readAll(points: PointTracks, seconds: number, smoothing: number): number[][] {
	return TRACKING_SETS.flatMap((set) =>
		Array.from({ length: points.people }, (_, person) => {
			const out = new Float32Array(setLength(set));
			points.read(seconds, person, set, smoothing, out);
			return bitsOf(out);
		}),
	);
}

/** Makes a file from a body, with a header of its own, as `encode` lays it out. */
async function pack(
	body: Uint8Array<ArrayBuffer>,
	header: {
		people?: number;
		sets?: number;
		complete?: number;
		width?: number;
		height?: number;
		duration?: number;
	} = {},
): Promise<Uint8Array<ArrayBuffer>> {
	const compressed = new Uint8Array(
		await new Response(
			new Blob([body]).stream().pipeThrough(new CompressionStream("deflate-raw")),
		).arrayBuffer(),
	);
	const file = new Uint8Array(39 + compressed.length);
	const view = new DataView(file.buffer);
	file.set(new TextEncoder().encode("WGNT"), 0);
	view.setUint8(4, 2);
	view.setUint16(5, header.people ?? 1, true);
	view.setUint8(7, 2);
	view.setUint8(8, 0);
	view.setUint8(9, header.sets ?? 1);
	view.setUint8(10, header.complete ?? 1);
	view.setFloat64(11, 1, true);
	view.setUint32(19, body.length, true);
	view.setUint32(23, header.width ?? PICTURE.width, true);
	view.setUint32(27, header.height ?? PICTURE.height, true);
	view.setFloat64(31, header.duration ?? PICTURE.duration, true);
	file.set(compressed, 39);
	return file;
}

/** The planes of `values`' bytes: all first bytes, then all second bytes... */
function planesOf(values: ArrayBuffer, size: number): Uint8Array<ArrayBuffer> {
	const bytes = new Uint8Array(values);
	const count = bytes.length / size;
	const out = new Uint8Array(bytes.length);
	for (let i = 0; i < count; i++) {
		for (let k = 0; k < size; k++) out[k * count + i] = bytes[i * size + k] ?? 0;
	}
	return out;
}

/** A body of one person with one body set of the given frame times, all seen, with no points. */
function bodyWithTimes(times: number[]): Uint8Array<ArrayBuffer> {
	const width = 33 * 7;
	const count = times.length;
	const parts = [
		new Uint8Array([1]),
		new Uint8Array(new Uint32Array([count]).buffer),
		planesOf(new Float64Array(times).buffer, 8),
		new Uint8Array(count).fill(1),
		planesOf(new Float32Array(count * width).buffer, 4),
	];
	const body = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
	let at = 0;
	for (const part of parts) {
		body.set(part, at);
		at += part.length;
	}
	return body;
}

describe("the points file", () => {
	test("encode then decode gives the same reads bit for bit, at any time, smoothing and person", async () => {
		const original = recorded(60, 11);
		original.finish();
		const decoded = await PointTracks.decode(await original.encode());
		expect(decoded.people).toBe(2);
		expect(decoded.models).toEqual(MODELS);
		expect(decoded.complete).toBe(true);
		const rand = prng(5);
		for (let i = 0; i < 40; i++) {
			// Times past the end, and between frames, read as the frame before them.
			const seconds = rand() * 2.6 - 0.1;
			const smoothing = [0, 0.5, 1.3, rand()][i % 4] ?? 0;
			expect(readAll(decoded, seconds, smoothing)).toEqual(
				readAll(original, seconds, smoothing),
			);
		}
		// The points are there to be read: the first person's body is seen at 0.1 s.
		expect(readAll(original, 0.1, 0)[0]?.[4]).toBe(bitsOf(Float32Array.of(1))[0]);
	});

	test("a file of one picture, and one of none, read back the same", async () => {
		const one = new PointTracks(1, MODELS);
		one.setMedia(PICTURE);
		const state = new People(1);
		state.update(pictureOf(0, prng(3)), 0, { mirror: false, smoothing: 0 });
		one.record(0, state);
		one.cover(1 / 30);
		one.finish();
		const decodedOne = await PointTracks.decode(await one.encode());
		expect(readAll(decodedOne, 0, 0)).toEqual(readAll(one, 0, 0));

		const none = new PointTracks(2, MODELS);
		none.setMedia(PICTURE);
		none.finish();
		const bytes = await none.encode();
		const decodedNone = await PointTracks.decode(bytes);
		expect(decodedNone.bytes).toBe(0);
		for (const set of readAll(decodedNone, 0.5, 0.5)) {
			expect(set.every((bits) => bits === 0)).toBe(true);
		}
	});

	test("only the sets asked for are written; the others read as nothing", async () => {
		const original = recorded(30, 21);
		original.finish();
		const full = await original.encode();
		const bodyOnly = await original.encode(["body"]);
		expect(bodyOnly.length).toBeLessThan(full.length);
		const decoded = await PointTracks.decode(bodyOnly);
		const out = new Float32Array(setLength("body"));
		decoded.read(0.2, 0, "body", 0, out);
		const want = new Float32Array(setLength("body"));
		original.read(0.2, 0, "body", 0, want);
		expect(bitsOf(out)).toEqual(bitsOf(want));
		const hands = new Float32Array(setLength("leftHand"));
		expect(decoded.read(0.2, 0, "leftHand", 0, hands)).toBe(true);
		expect(hands.every((value) => value === 0)).toBe(true);
	});

	test("an incomplete analysis keeps how far it covers: a frame past it is not seen", async () => {
		const partial = recorded(30, 8);
		partial.cover(0.5);
		const decoded = await PointTracks.decode(await partial.encode());
		expect(decoded.complete).toBe(false);
		expect(decoded.covered).toBe(0.5);
		const out = new Float32Array(setLength("body"));
		decoded.read(0.9, 0, "body", 0, out);
		expect(out.every((value) => value === 0)).toBe(true);
		decoded.read(0.2, 0, "body", 0, out);
		expect(out[4]).toBe(1);
	});

	test("a read into an array of the wrong length is refused", () => {
		const points = recorded(3, 2);
		expect(() => points.read(0, 0, "face", 0, new Float32Array(3))).toThrow(RangeError);
	});

	test("a file that isn't a points file, is newer, or is truncated is refused with a sentence", async () => {
		const good = await recorded(20, 4).encode();
		const text = new TextEncoder().encode(
			"this is not a points file, it is text and is longer than a header",
		);
		await expect(PointTracks.decode(text)).rejects.toThrow("This isn't a points file.");
		await expect(PointTracks.decode(good.subarray(0, 10))).rejects.toThrow(/truncated/);
		const newer = good.slice();
		newer[4] = 3;
		await expect(PointTracks.decode(newer)).rejects.toThrow(
			"The points file is version 3; this player reads version 2.",
		);
		await expect(PointTracks.decode(good.subarray(0, good.length - 12))).rejects.toThrow(
			/corrupt/,
		);
	});

	test("a corrupt body is refused, and a body longer than its bytes can hold is refused before inflating", async () => {
		const good = await recorded(20, 4).encode();
		const garbage = good.slice();
		for (let i = 23; i < garbage.length; i++) garbage[i] = (i * 37) & 0xff;
		await expect(PointTracks.decode(garbage)).rejects.toThrow(/corrupt/);

		const huge = good.slice();
		new DataView(huge.buffer).setUint32(19, 0xffffffff, true);
		await expect(PointTracks.decode(huge)).rejects.toThrow(/longer than its bytes can hold/);

		const wrongLength = good.slice();
		const declared = new DataView(wrongLength.buffer).getUint32(19, true);
		new DataView(wrongLength.buffer).setUint32(19, declared + 5, true);
		await expect(PointTracks.decode(wrongLength)).rejects.toThrow(/doesn't inflate/);
	});

	test("a row count that cannot fit in the body is refused before its rows are allocated", async () => {
		const body = new Uint8Array(1 + 4);
		body[0] = 1;
		new DataView(body.buffer).setUint32(1, 0xffffffff, true);
		await expect(PointTracks.decode(await pack(body))).rejects.toThrow(/truncated/);
	});

	test("a set's flag other than 0 or 1, and frame times out of order, are refused", async () => {
		const flag = new Uint8Array([7]);
		await expect(PointTracks.decode(await pack(flag))).rejects.toThrow("neither 0 nor 1");
		const outOfOrder = bodyWithTimes([0.5, 0.2]);
		await expect(PointTracks.decode(await pack(outOfOrder))).rejects.toThrow(
			"not finite and in order",
		);
	});

	test("the picture's size and duration are written and read back; a picture without them can't be written", async () => {
		const original = recorded(10, 13);
		original.finish();
		const decoded = await PointTracks.decode(await original.encode());
		expect(decoded.media).toEqual(PICTURE);
		const none = new PointTracks(1, MODELS);
		none.finish();
		await expect(none.encode()).rejects.toThrow("has no size or duration yet");
		expect(() => {
			none.setMedia({ width: 0, height: 4, duration: 1 });
		}).toThrow(RangeError);
		expect(() => {
			none.setMedia({ width: 4, height: 4, duration: Number.NaN });
		}).toThrow(RangeError);
	});

	test("a header with no picture size or duration is refused", async () => {
		const bytes = await pack(new Uint8Array(0), { width: 0 });
		await expect(PointTracks.decode(bytes)).rejects.toThrow("no picture size or duration");
		const long = await pack(new Uint8Array(0), { duration: -1 });
		await expect(PointTracks.decode(long)).rejects.toThrow("no picture size or duration");
	});

	test("a header with a set, person or model that doesn't exist is refused", async () => {
		const good = await recorded(5, 9).encode();
		const people = good.slice();
		new DataView(people.buffer).setUint16(5, 9, true);
		await expect(PointTracks.decode(people)).rejects.toThrow("has 9 people");
		const sets = good.slice();
		sets[9] = 0x80;
		await expect(PointTracks.decode(sets)).rejects.toThrow("header is malformed");
	});
});

describe("a loaded file", () => {
	/** The data: address of bytes, as an export's file is read where it can't be fetched. */
	function dataUrl(bytes: Uint8Array): string {
		let binary = "";
		for (const byte of bytes) binary += String.fromCharCode(byte);
		return `data:application/octet-stream;base64,${btoa(binary)}`;
	}

	test("loads as ready, and its reads are the analysis's, bit for bit", async () => {
		const original = recorded(40, 31);
		original.finish();
		const loaded = loadPoints(dataUrl(await original.encode()));
		expect(loaded.state.state).toBe("loading");
		const out = new Float32Array(setLength("face"));
		expect(loaded.read(0.3, 0, "face", 0.4, out)).toBe(true);
		expect(out.every((value) => value === 0)).toBe(true);
		await loaded.done;
		expect(loaded.state).toEqual({ state: "ready", progress: 1 });
		expect(loaded.finished).toBe(true);
		expect(loaded.progress).toBe(1);
		for (const set of TRACKING_SETS) {
			const a = new Float32Array(setLength(set));
			const b = new Float32Array(setLength(set));
			original.read(0.7, 1, set, 0.6, a);
			loaded.read(0.7, 1, set, 0.6, b);
			expect(bitsOf(b)).toEqual(bitsOf(a));
		}
	});

	test("a file that can't be decoded fails with its sentence", async () => {
		const loaded = loadPoints(
			dataUrl(
				new TextEncoder().encode("not points at all, really, and longer than a header is"),
			),
		);
		await expect(loaded.done).rejects.toThrow("This isn't a points file.");
		expect(loaded.state).toEqual({
			state: "failed",
			message: "This isn't a points file.",
			progress: 0,
			fault: "points",
		});
		expect(loaded.finished).toBe(false);
	});

	test("a file that is closed before it loads rejects done, and loads nothing", async () => {
		const original = recorded(5, 2);
		original.finish();
		const loaded = loadPoints(dataUrl(await original.encode()));
		loaded.close();
		await expect(loaded.done).rejects.toThrow("The points file was closed.");
		expect(loaded.finished).toBe(false);
	});
});
