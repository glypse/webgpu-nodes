import { describe, expect, it } from "bun:test";

import { playerClock } from "./wasm-player";

describe("the player clock", () => {
	it("steps in whole frames when not in real time", () => {
		const clock = playerClock(60, false);
		clock.seek(0);
		clock.step(3);
		const now = clock.read();
		expect(now.frame).toBe(3);
		expect(now.time).toBeCloseTo(3 / 60);
	});
});
