import { describe, expect, it } from "bun:test";

import { sourceTexel, turnedSize } from "./upload";

describe("turnedSize", () => {
	it("swaps the sides on odd quarter turns", () => {
		expect(turnedSize(4, 2, 0)).toEqual({ width: 4, height: 2 });
		expect(turnedSize(4, 2, 1)).toEqual({ width: 2, height: 4 });
		expect(turnedSize(4, 2, 2)).toEqual({ width: 4, height: 2 });
		expect(turnedSize(4, 2, 3)).toEqual({ width: 2, height: 4 });
		expect(turnedSize(4, 2, -1)).toEqual({ width: 2, height: 4 });
	});
});

describe("sourceTexel", () => {
	it("maps every texel of the turned image to one source texel", () => {
		for (let width = 1; width <= 6; width++) {
			for (let height = 1; height <= 6; height++) {
				for (let q = 0; q < 4; q++) {
					const size = turnedSize(width, height, q);
					const seen = new Set<string>();
					for (let y = 0; y < size.height; y++) {
						for (let x = 0; x < size.width; x++) {
							const s = sourceTexel(x, y, width, height, q);
							expect(s.x).toBeGreaterThanOrEqual(0);
							expect(s.x).toBeLessThan(width);
							expect(s.y).toBeGreaterThanOrEqual(0);
							expect(s.y).toBeLessThan(height);
							seen.add(`${String(s.x)},${String(s.y)}`);
						}
					}
					expect(seen.size).toBe(width * height);
				}
			}
		}
	});

	it("turns clockwise: the source's top left lands at the top right", () => {
		// 3 wide, 2 high: the turned image is 2 wide, 3 high.
		expect(sourceTexel(1, 0, 3, 2, 1)).toEqual({ x: 0, y: 0 });
		// The source's bottom left goes to the top left.
		expect(sourceTexel(0, 0, 3, 2, 1)).toEqual({ x: 0, y: 1 });
	});

	it("turns half way round by reversing both axes", () => {
		expect(sourceTexel(0, 0, 3, 2, 2)).toEqual({ x: 2, y: 1 });
	});

	it("turns counter-clockwise for three quarter turns", () => {
		// The source's top right goes to the top left.
		expect(sourceTexel(0, 0, 3, 2, 3)).toEqual({ x: 2, y: 0 });
	});
});
