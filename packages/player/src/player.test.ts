import { expect, test } from "bun:test";

import type { FrameInputs, PlayerClock, Timing } from "./core";
import { FrameLoop } from "./frame-loop";
import { Player } from "./player";

/** A clock that is always due a frame while playing, and counts drawn frames. */
function fakeClock(): PlayerClock & { drawns: number } {
	let time = 0;
	return {
		drawns: 0,
		setTiming: () => undefined,
		tick(elapsed) {
			time += elapsed;
			return true;
		},
		drawn() {
			this.drawns += 1;
		},
		seek(to) {
			time = to;
		},
		step: () => undefined,
		read: (): FrameInputs => ({ time, delta: 0, frame: 0 }),
	};
}

const timing: Timing = { fps: 60, realtime: true };

/** A frame loop whose frames run when the test says. */
function manualFrames() {
	const callbacks = new Map<number, (timestamp: number) => void>();
	let next = 1;
	const loop = new FrameLoop(
		(callback) => {
			const id = next++;
			callbacks.set(id, callback);
			return id;
		},
		(id) => {
			callbacks.delete(id);
		},
	);
	return {
		loop,
		run(timestamp: number) {
			const due = [...callbacks.values()];
			callbacks.clear();
			for (const callback of due) callback(timestamp);
		},
	};
}

test("a player not shown keeps its clock but draws nothing until shown", () => {
	const frames = manualFrames();
	const clock = fakeClock();
	let drawn = 0;
	const player = new Player(
		clock,
		timing,
		() => {
			drawn += 1;
			return undefined;
		},
		frames.loop,
	);
	player.shown = false;
	player.play();
	frames.run(0);
	frames.run(16);
	expect(drawn).toBe(0);
	expect(player.now.time).toBeGreaterThan(0);
	player.shown = true;
	frames.run(32);
	expect(drawn).toBe(1);
});

test("destroying a player cancels its frame request", () => {
	const frames = manualFrames();
	let drawn = 0;
	const player = new Player(
		fakeClock(),
		timing,
		() => {
			drawn += 1;
			return undefined;
		},
		frames.loop,
	);
	player.destroy();
	frames.run(0);
	expect(drawn).toBe(0);
});
