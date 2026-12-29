import { describe, expect, test } from "bun:test";

import {
	type Body,
	type Face,
	type Hand,
	type Landmark,
	writeBody,
	writeExpressions,
	writeFace,
	writeHand,
} from "./points";

const point = (x: number, y: number, z: number, visibility?: number): Landmark => ({
	x,
	y,
	z,
	visibility,
});

function hand(handedness: "Left" | "Right"): Hand {
	const landmarks = Array.from({ length: 21 }, () => point(0.25, 0.5, -0.1));
	const worldLandmarks = Array.from({ length: 21 }, () => point(0.01, -0.02, -0.05));
	return { handedness, score: 0.9, landmarks, worldLandmarks };
}

describe("writeHand", () => {
	test("y goes up, depth is -z, metres are y up and towards the viewer positive", () => {
		const out = new Float32Array(21 * 8);
		writeHand(hand("Left"), false, out);
		expect(Array.from(out.subarray(0, 8))).toEqual(
			[0.25, 0.5, 0.1, 0.9, 1, 0.01, 0.02, 0.05].map((v) => Math.fround(v)),
		);
	});

	test("a mirrored picture flips x of the positions and of the metres, nothing else", () => {
		const out = new Float32Array(21 * 8);
		writeHand(hand("Right"), true, out);
		expect(Array.from(out.subarray(0, 8))).toEqual(
			[0.75, 0.5, 0.1, 0.9, 1, -0.01, 0.02, 0.05].map((v) => Math.fround(v)),
		);
	});

	test("the points are written in order, one after another", () => {
		const landmarks = Array.from({ length: 21 }, (_, i) => point(i / 100, 0, 0));
		const out = new Float32Array(21 * 8);
		writeHand({ ...hand("Left"), landmarks }, false, out);
		expect(out[8 * 20]).toBeCloseTo(0.2, 6);
	});

	test("a hand with too few points is refused", () => {
		expect(() => {
			writeHand({ ...hand("Left"), landmarks: [] }, false, new Float32Array(168));
		}).toThrow(RangeError);
	});
});

describe("writeBody", () => {
	const body: Body = {
		landmarks: Array.from({ length: 33 }, (_, i) =>
			point(0.5, 0.25, 0.2, i === 0 ? 0.4 : undefined),
		),
		worldLandmarks: Array.from({ length: 33 }, () => point(0.1, 0.2, 0.3)),
	};

	test("confidence is visibility, and a missing visibility is fully visible", () => {
		const out = new Float32Array(33 * 8);
		writeBody(body, false, out);
		expect(out[3]).toBeCloseTo(0.4, 6);
		expect(out[8 + 3]).toBe(1);
		expect(Array.from(out.subarray(0, 8))).toEqual(
			[0.5, 0.75, -0.2, 0.4, 1, 0.1, -0.2, -0.3].map((v) => Math.fround(v)),
		);
	});

	test("a mirror flips x in the picture and in metres", () => {
		const out = new Float32Array(33 * 8);
		writeBody(body, true, out);
		expect(out[0]).toBeCloseTo(0.5, 6);
		expect(out[5]).toBeCloseTo(-0.1, 6);
	});
});

describe("writeFace and writeExpressions", () => {
	const face: Face = {
		landmarks: Array.from({ length: 478 }, () => point(0.1, 0.9, -0.05)),
		blendshapes: Array.from({ length: 52 }, (_, i) => i / 100),
	};

	test("a face's points have confidence 1 and no metres", () => {
		const out = new Float32Array(478 * 8);
		writeFace(face, false, out);
		expect(Array.from(out.subarray(0, 8))).toEqual(
			[0.1, 0.1, 0.05, 1, 1, 0, 0, 0].map((v) => Math.fround(v)),
		);
	});

	test("expressions are copied in the model's order", () => {
		const out = new Float32Array(52);
		writeExpressions(face, out);
		expect(out[51]).toBeCloseTo(0.51, 6);
		expect(out[0]).toBe(0);
	});

	test("a face with too few expressions is refused", () => {
		expect(() => {
			writeExpressions({ ...face, blendshapes: [] }, new Float32Array(52));
		}).toThrow(RangeError);
	});
});
