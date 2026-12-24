import { describe, expect, it } from "bun:test";

import { regionCapacity, wordsOf } from "./blocks";

describe("wordsOf", () => {
	it("rounds a byte count up to whole words", () => {
		expect([wordsOf(0), wordsOf(4), wordsOf(5), wordsOf(257)]).toEqual([0, 4, 8, 260]);
	});
});

describe("regionCapacity", () => {
	it("keeps a buffer that fits and isn't much too large", () => {
		expect(regionCapacity(1024, 1024)).toBe(1024);
		expect(regionCapacity(1024, 256)).toBe(1024);
	});

	it("doubles a buffer that is too small, or takes what's needed when that is more", () => {
		expect(regionCapacity(0, 260)).toBe(260);
		expect(regionCapacity(1024, 1028)).toBe(2048);
		expect(regionCapacity(1024, 4096)).toBe(4096);
	});

	it("gives back a large buffer that a frame needs a fraction of, to twice what's needed", () => {
		expect(regionCapacity(64 * 1024, 4 * 1024)).toBe(8 * 1024);
		expect(regionCapacity(64 * 1024, 8 * 1024)).toBe(16 * 1024);
		expect(regionCapacity(64 * 1024, 16 * 1024)).toBe(64 * 1024);
	});

	it("never gives back a small buffer", () => {
		expect(regionCapacity(8 * 1024, 16)).toBe(8 * 1024);
	});

	it("grows over a run of frames without shrinking in between", () => {
		let capacity = 0;
		const sizes = [256, 512, 300, 1200, 600, 2000];
		for (const size of sizes) {
			capacity = regionCapacity(capacity, size);
			expect(capacity).toBeGreaterThanOrEqual(size);
		}
		expect(capacity).toBe(2400);
	});
});
