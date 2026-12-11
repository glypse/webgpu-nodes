import { expect, test } from "bun:test";

import { FrameLoop } from "./frame-loop";

/** A fake browser frame clock: requests queue up until `fire` runs them. */
function fakeRaf() {
	let next = 1;
	const queued = new Map<number, (timestamp: number) => void>();
	const cancelled: number[] = [];
	return {
		raf: (callback: (timestamp: number) => void) => {
			const handle = next++;
			queued.set(handle, callback);
			return handle;
		},
		cancel: (handle: number) => {
			cancelled.push(handle);
			queued.delete(handle);
		},
		fire(timestamp: number) {
			const pending = [...queued.values()];
			queued.clear();
			for (const callback of pending) callback(timestamp);
		},
		get queued() {
			return queued.size;
		},
		cancelled,
	};
}

test("one browser frame request serves every callback, with the same timestamp", () => {
	const clock = fakeRaf();
	const loop = new FrameLoop(clock.raf, clock.cancel);
	const seen: [string, number][] = [];
	loop.add((t) => seen.push(["a", t]));
	loop.add((t) => seen.push(["b", t]));
	expect(clock.queued).toBe(1);
	clock.fire(16);
	expect(seen).toEqual([
		["a", 16],
		["b", 16],
	]);
});

test("a callback requested during a frame waits for the next one", () => {
	const clock = fakeRaf();
	const loop = new FrameLoop(clock.raf, clock.cancel);
	const calls: number[] = [];
	loop.add((t) => {
		calls.push(t);
		loop.add((later) => calls.push(later));
	});
	clock.fire(1);
	expect(calls).toEqual([1]);
	clock.fire(2);
	expect(calls).toEqual([1, 2]);
});

test("cancelling the last callback cancels the browser request", () => {
	const clock = fakeRaf();
	const loop = new FrameLoop(clock.raf, clock.cancel);
	const first = loop.add(() => undefined);
	const second = loop.add(() => undefined);
	loop.cancel(first);
	expect(clock.cancelled).toEqual([]);
	loop.cancel(second);
	expect(clock.cancelled).toEqual([1]);
	expect(clock.queued).toBe(0);
});

test("cancelling an unknown or already run callback does nothing", () => {
	const clock = fakeRaf();
	const loop = new FrameLoop(clock.raf, clock.cancel);
	const id = loop.add(() => undefined);
	clock.fire(0);
	loop.cancel(id);
	loop.cancel(999);
	expect(clock.cancelled).toEqual([]);
});
