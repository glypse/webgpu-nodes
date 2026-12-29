import { describe, expect, test } from "bun:test";

import { OneEuro } from "./filter";

const FPS = 30;
const PICTURE_PX = 640;

/** A seeded normal generator, so the tests are the same every run. */
function normals(seed: number): () => number {
	let state = seed;
	const uniform = () => {
		state = (state * 1103515245 + 12345) % 2147483648;
		return (state + 1) / 2147483649;
	};
	return () => Math.sqrt(-2 * Math.log(uniform())) * Math.cos(2 * Math.PI * uniform());
}

describe("OneEuro", () => {
	test("smoothing 0 passes every value through, untouched", () => {
		const filter = new OneEuro(1);
		const values = [0.3, 0.31, 0.2, 0.9];
		values.forEach((value, k) => {
			expect(filter.filter(0, k / FPS, value, 0)).toBe(value);
		});
	});

	test("a still point's jitter of 1 to 3 px comes out under 0.5 px at smoothing 0.5", () => {
		for (const px of [1, 2, 3]) {
			const gauss = normals(px);
			const filter = new OneEuro(1);
			const sigma = px / PICTURE_PX;
			let sum = 0;
			let sumSquares = 0;
			let count = 0;
			for (let k = 0; k < 900; k++) {
				const out = filter.filter(0, k / FPS, 0.5 + sigma * gauss(), 0.5);
				if (k >= 60) {
					sum += out;
					sumSquares += out * out;
					count++;
				}
			}
			const mean = sum / count;
			const deviation = Math.sqrt(sumSquares / count - mean * mean) * PICTURE_PX;
			expect(deviation).toBeLessThan(0.5);
		}
	});

	test("a move of one picture width a second lags by under 2 frames at 30 a second", () => {
		const filter = new OneEuro(1);
		let out = 0;
		let raw = 0;
		for (let k = 0; k < 300; k++) {
			const time = k / FPS;
			raw = time;
			out = filter.filter(0, time, raw, 0.5);
		}
		const lagFrames = ((raw - out) / 1) * FPS;
		expect(lagFrames).toBeGreaterThan(0);
		expect(lagFrames).toBeLessThan(2);
	});

	test("a lost point starts over: its next sample is taken as it is", () => {
		const filter = new OneEuro(1);
		for (let k = 0; k < 60; k++) filter.filter(0, k / FPS, 0.2, 1);
		filter.reset(0);
		expect(filter.filter(0, 60 / FPS, 0.9, 1)).toBe(0.9);
	});

	test("smoothing changed on the way keeps the values finite, and 0 passes through again", () => {
		const filter = new OneEuro(1);
		let time = 0;
		for (const smoothing of [0.5, 1, 0.25, 0, 0.75]) {
			for (let k = 0; k < 30; k++) {
				time += 1 / FPS;
				const raw = 0.5 + 0.01 * Math.sin(time * 7);
				const out = filter.filter(0, time, raw, smoothing);
				expect(Number.isFinite(out)).toBe(true);
				if (smoothing === 0) expect(out).toBe(raw);
			}
		}
	});

	test("irregular time steps keep the lag of a move near 1.5 frames", () => {
		const gauss = normals(7);
		const filter = new OneEuro(1);
		let time = 0;
		let lagSum = 0;
		let samples = 0;
		for (let k = 0; k < 600; k++) {
			time += 1 / FPS + (gauss() * 0.005) / 1;
			time = Math.max(time, k / FPS);
			const out = filter.filter(0, time, time, 0.5);
			if (k > 100) {
				lagSum += (time - out) * FPS;
				samples++;
			}
		}
		const lagFrames = lagSum / samples;
		expect(lagFrames).toBeGreaterThan(0);
		expect(lagFrames).toBeLessThan(2.5);
	});

	test("a repeated time gives the previous value's step, without dividing by zero", () => {
		const filter = new OneEuro(1);
		filter.filter(0, 1, 0.5, 0.5);
		expect(Number.isFinite(filter.filter(0, 1, 0.6, 0.5))).toBe(true);
	});
});
