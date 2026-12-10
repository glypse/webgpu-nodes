import { describe, expect, it } from "bun:test";

import * as core from "$core";
import * as player from "$player";

// `$player` copies these from the core so exports don't load the WASM. These keep the copies equal.

describe("$player's copies of the core", () => {
	it("names the same plan targets and uniform fields", () => {
		expect(player.PLAN_TARGET).toBe(core.PLAN_TARGET);
		expect(player.DISPLAY_P3_FIELD).toBe(core.DISPLAY_P3_FIELD);
		expect(player.SIMULATION_DELTA_FIELD).toBe(core.SIMULATION_DELTA_FIELD);
	});

	it("has the core's Display P3 matrix and its WGSL", () => {
		expect(player.SRGB_TO_DISPLAY_P3).toEqual(core.SRGB_TO_DISPLAY_P3);
		expect(player.wgslMat3(player.SRGB_TO_DISPLAY_P3)).toBe(
			core.wgslMat3(core.SRGB_TO_DISPLAY_P3),
		);
	});

	it("gives the core's mip level counts and weights", () => {
		for (let size = 1; size <= 300; size++) {
			expect(player.mipLevelCount({ width: size, height: 1 })).toBe(
				core.mipLevelCount({ width: size, height: 1 }),
			);
			for (let i = 0; i < Math.max(1, Math.floor(size / 2)); i++) {
				expect(player.mipWeights(size, i)).toEqual(core.mipWeights(size, i));
			}
		}
	});

	it("resolves sizes and video times as the core does", () => {
		const env = { canvas: { width: 1000, height: 613 }, resource: () => undefined };
		const scaled = { kind: "scale" as const, scale: 0.37, of: "canvas" as const };
		expect(player.resolveSize(scaled, env)).toEqual(core.resolveSize(scaled, env));
		const playback = { start: 1.5, speed: 2, end: "loop" as const };
		for (const time of [0, 1.5, 2.2, 9.9, 40]) {
			expect(player.videoTime(playback, time, 3.3)).toBe(core.videoTime(playback, time, 3.3));
		}
	});

	it("plans passes in the order the core does", () => {
		const pass = (id: string) =>
			({ id, kind: "render", reads: [], writes: [] }) as unknown as core.PlanNode;
		const nodes = [pass("a"), pass("b")];
		expect(player.planPasses(nodes)).toEqual(core.planPasses(nodes));
	});
});
