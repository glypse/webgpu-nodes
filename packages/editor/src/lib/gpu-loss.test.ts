import { expect, test } from "bun:test";

import { forgetLoss, LOSS_MEMORY_MS, lossRecorded, type LossStorage, recordLoss } from "./gpu-loss";

function memory(): LossStorage {
	const items = new Map<string, string>();
	return {
		getItem: (key) => items.get(key) ?? null,
		setItem: (key, value) => void items.set(key, value),
		removeItem: (key) => void items.delete(key),
	};
}

test("a loss is remembered for its plan only", () => {
	const store = memory();
	recordLoss("webgpu|a", 1000, store);
	expect(lossRecorded("webgpu|a", 2000, store)).toBe(true);
	expect(lossRecorded("webgpu|b", 2000, store)).toBe(false);
});

test("a loss is forgotten after 5 minutes", () => {
	const store = memory();
	recordLoss("k", 0, store);
	expect(lossRecorded("k", LOSS_MEMORY_MS - 1, store)).toBe(true);
	expect(lossRecorded("k", LOSS_MEMORY_MS, store)).toBe(false);
	expect(lossRecorded("k", 1, store)).toBe(false);
});

test("a finished frame forgets it", () => {
	const store = memory();
	recordLoss("k", 0, store);
	forgetLoss(store);
	expect(lossRecorded("k", 1, store)).toBe(false);
});

test("garbage in storage is no loss", () => {
	const store = memory();
	store.setItem("webgpu-nodes:gpu-loss", "{nope");
	expect(lossRecorded("k", 1, store)).toBe(false);
});
