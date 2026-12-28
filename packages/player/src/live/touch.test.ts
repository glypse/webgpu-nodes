import { describe, expect, test } from "bun:test";

import type { CursorBox, CursorEnv } from "./cursor";
import { startLiveInputs } from "./provider";
import { MAX_QUEUED } from "./queue";

const channels = (index: number) =>
	["x", "y", "down", "pressed", "pressure", "id"].map((c) => `touch.${String(index)}.${c}`);
const ALL = [...[0, 1, 2, 3].flatMap(channels), "touch.count"];

/** A page with a canvas whose picture is `box`, a window of 800 by 600 and a hand-made clock. */
function setup(names: readonly string[] = ALL) {
	const events = new EventTarget();
	let count = 0;
	const add = events.addEventListener.bind(events);
	const remove = events.removeEventListener.bind(events);
	events.addEventListener = (type, callback, options) => {
		count += 1;
		add(type, callback, options);
	};
	events.removeEventListener = (type, callback, options) => {
		count -= 1;
		remove(type, callback, options);
	};
	const page = { box: { left: 100, top: 50, width: 400, height: 200 } as CursorBox | undefined };
	const env: CursorEnv = {
		target: events,
		size: () => ({ width: 800, height: 600 }),
		box: () => page.box,
	};
	const canvas = { width: 200, height: 100 } as unknown as HTMLCanvasElement;
	let changes = 0;
	const inputs = startLiveInputs(names, {
		canvas: () => canvas,
		changed: () => {
			changes += 1;
		},
		env,
	});
	let frame = 0;
	return {
		inputs,
		page,
		get listeners() {
			return count;
		},
		get changes() {
			return changes;
		},
		next(playing = true) {
			frame += 1;
			inputs?.advance(frame, playing);
		},
		/** The values of finger `index`: x, y, down, pressed, pressure, id. */
		finger(index: number) {
			return channels(index).map((name) => inputs?.source(name));
		},
		count() {
			return inputs?.source("touch.count");
		},
		touch(
			type: string,
			init: { id: number; x: number; y: number; pressure?: number; kind?: string },
		) {
			events.dispatchEvent(
				Object.assign(new Event(type), {
					pointerId: init.id,
					clientX: init.x,
					clientY: init.y,
					pressure: init.pressure ?? 0.5,
					pointerType: init.kind ?? "touch",
					isPrimary: init.id === 1,
				}),
			);
		},
		blur() {
			events.dispatchEvent(new Event("blur"));
		},
	};
}

/** A point in the canvas' box, as its UV (u, v) says. */
const at = (u: number, v: number) => ({ x: 100 + u * 400, y: 50 + (1 - v) * 200 });

describe("the touch provider", () => {
	test("a plan that reads no touch value has no touch listener", () => {
		expect(setup(["cursor.x"]).listeners).toBe(6);
		const page = setup([]);
		expect(page.inputs).toBeUndefined();
		expect(page.listeners).toBe(0);
	});

	test("it listens on the window, and stop removes every listener", () => {
		const page = setup();
		expect(page.listeners).toBe(5);
		page.inputs?.stop();
		expect(page.listeners).toBe(0);
	});

	test("nothing is touched until a finger lands: defaults, no id, no count", () => {
		const page = setup();
		page.next();
		expect(page.finger(0)).toEqual([undefined, undefined, 0, 0, 0, 0]);
		expect(page.count()).toBe(0);
	});

	test("fingers take the lowest free index, with an id each that counts up from 1", () => {
		const page = setup();
		page.touch("pointerdown", { id: 7, ...at(0.25, 0.75), pressure: 0.25 });
		page.touch("pointerdown", { id: 9, ...at(0.5, 0.5), pressure: 1 });
		page.next();
		expect(page.finger(0)).toEqual([0.25, 0.75, 1, 1, 0.25, 1]);
		expect(page.finger(1)).toEqual([0.5, 0.5, 1, 1, 1, 2]);
		expect(page.finger(2)).toEqual([undefined, undefined, 0, 0, 0, 0]);
		expect(page.count()).toBe(2);
		// The next frame: still down, no longer just pressed, and moving.
		page.touch("pointermove", { id: 9, ...at(0.75, 0.25), pressure: 0.5 });
		page.next();
		expect(page.finger(1)).toEqual([0.75, 0.25, 1, 0, 0.5, 2]);
		expect(page.finger(0)).toEqual([0.25, 0.75, 1, 0, 0.25, 1]);
	});

	test("the count is the same whatever finger a node reads, and reads without any", () => {
		const page = setup(["touch.count"]);
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5) });
		page.touch("pointerdown", { id: 2, ...at(0.6, 0.5) });
		page.touch("pointerdown", { id: 3, ...at(0.7, 0.5) });
		page.next();
		expect(page.count()).toBe(3);
		page.touch("pointerup", { id: 2, ...at(0.6, 0.5) });
		page.next();
		expect(page.count()).toBe(2);
	});

	test("a tap shorter than a frame shows as pressed, then with nothing down, and keeps its place", () => {
		const page = setup();
		page.touch("pointerdown", { id: 1, ...at(0.4, 0.6) });
		page.touch("pointerup", { id: 1, ...at(0.4, 0.6) });
		page.next();
		expect(page.finger(0)).toEqual([0.4, 0.6, 1, 1, 0.5, 1]);
		page.next();
		// Lifted: down is off, the position and the id stay.
		expect(page.finger(0)).toEqual([0.4, 0.6, 0, 0, 0, 1]);
		page.next();
		expect(page.finger(0)).toEqual([0.4, 0.6, 0, 0, 0, 1]);
		expect(page.count()).toBe(0);
	});

	test("two taps between frames show as two, in order, with an id each", () => {
		const page = setup(["touch.0.down", "touch.0.pressed", "touch.0.id"]);
		for (const id of [1, 2]) {
			page.touch("pointerdown", { id, ...at(0.5, 0.5) });
			page.touch("pointerup", { id, ...at(0.5, 0.5) });
		}
		const seen: (number | undefined)[][] = [];
		for (let i = 0; i < 5; i++) {
			page.next();
			seen.push(
				["touch.0.down", "touch.0.pressed", "touch.0.id"].map((n) =>
					page.inputs?.source(n),
				),
			);
		}
		expect(seen).toEqual([
			[1, 1, 1],
			[0, 0, 1],
			[1, 1, 2],
			[0, 0, 2],
			[0, 0, 2],
		]);
	});

	test("a finger lifted while others stay frees its index for the next, and the others keep theirs", () => {
		const page = setup();
		for (const id of [1, 2, 3]) page.touch("pointerdown", { id, ...at(0.1 * id, 0.5) });
		page.next();
		page.touch("pointerup", { id: 2, ...at(0.2, 0.5) });
		page.next();
		expect(page.finger(1)[2]).toBe(0);
		page.next();
		page.touch("pointerdown", { id: 4, ...at(0.9, 0.5) });
		page.next();
		// The new finger takes the free index 1, with a new id; the others are as they were.
		expect(page.finger(1)).toEqual([0.9, 0.5, 1, 1, 0.5, 4]);
		expect(page.finger(0)[5]).toBe(1);
		expect(page.finger(2)[5]).toBe(3);
		expect(page.finger(0)[2]).toBe(1);
		expect(page.finger(2)[2]).toBe(1);
		expect(page.count()).toBe(3);
	});

	test("a finger landing where a release hasn't shown yet waits behind it", () => {
		const page = setup(["touch.0.down", "touch.0.pressed", "touch.0.id"]);
		const read = () =>
			["down", "pressed", "id"].map((c) => page.inputs?.source(`touch.0.${c}`));
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5) });
		page.next();
		page.touch("pointerup", { id: 1, ...at(0.5, 0.5) });
		page.touch("pointerdown", { id: 2, ...at(0.5, 0.5) });
		page.next();
		expect(read()).toEqual([0, 0, 1]);
		page.next();
		expect(read()).toEqual([1, 1, 2]);
	});

	test("a finger that lands off the canvas is the page's, wherever it goes", () => {
		const page = setup();
		page.touch("pointerdown", { id: 1, x: 50, y: 300 });
		page.touch("pointermove", { id: 1, ...at(0.5, 0.5) });
		page.next();
		expect(page.finger(0)[2]).toBe(0);
		expect(page.count()).toBe(0);
		page.touch("pointerup", { id: 1, ...at(0.5, 0.5) });
		// The same id may land on the canvas later.
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5) });
		page.next();
		expect(page.finger(0)[2]).toBe(1);
	});

	test("a finger that goes off the canvas goes on, beyond 0 to 1", () => {
		const page = setup();
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5) });
		page.touch("pointermove", { id: 1, x: 700, y: 0 });
		page.next();
		expect(page.finger(0).slice(0, 3)).toEqual([1.5, 1.25, 1]);
	});

	test("the browser cancelling the finger, as it does when the page scrolls, lifts it", () => {
		const page = setup();
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5) });
		page.next();
		page.touch("pointercancel", { id: 1, ...at(0.5, 0.5) });
		page.next();
		expect(page.finger(0).slice(2, 4)).toEqual([0, 0]);
		expect(page.count()).toBe(0);
	});

	test("losing focus lifts every finger", () => {
		const page = setup();
		page.touch("pointerdown", { id: 1, ...at(0.2, 0.5) });
		page.touch("pointerdown", { id: 2, ...at(0.4, 0.5) });
		page.next();
		page.blur();
		page.next();
		expect(page.finger(0).slice(2, 4)).toEqual([0, 0]);
		expect(page.finger(1).slice(2, 4)).toEqual([0, 0]);
		expect(page.count()).toBe(0);
	});

	test("a mouse and a pen aren't fingers", () => {
		const page = setup();
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5), kind: "mouse" });
		page.touch("pointerdown", { id: 2, ...at(0.5, 0.5), kind: "pen" });
		page.next();
		expect(page.finger(0)[2]).toBe(0);
		expect(page.count()).toBe(0);
	});

	test("only ten fingers count: an eleventh is ignored until one lifts", () => {
		const names = Array.from({ length: 10 }, (_, i) => channels(i)).flat();
		const page = setup([...names, "touch.count"]);
		for (let id = 1; id <= 11; id++) page.touch("pointerdown", { id, ...at(0.5, 0.5) });
		page.next();
		expect(page.count()).toBe(10);
		page.touch("pointerup", { id: 3, ...at(0.5, 0.5) });
		page.touch("pointerup", { id: 11, ...at(0.5, 0.5) });
		page.next();
		expect(page.count()).toBe(9);
	});

	test("the position follows the canvas as the page moves it under a still finger", () => {
		const page = setup();
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5) });
		page.next();
		expect(page.finger(0).slice(0, 2)).toEqual([0.5, 0.5]);
		page.page.box = { left: 100, top: 150, width: 400, height: 200 };
		page.next();
		expect(page.finger(0).slice(0, 2)).toEqual([0.5, 1]);
	});

	test("a frame drawn twice, while playing, shows the same values and takes no new step", () => {
		const page = setup();
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5) });
		page.touch("pointerup", { id: 1, ...at(0.5, 0.5) });
		page.inputs?.advance(1, true);
		page.inputs?.advance(1, true);
		expect(page.finger(0)[3]).toBe(1);
		page.inputs?.advance(2, true);
		expect(page.finger(0)[2]).toBe(0);
	});

	test("paused, a change draws the frame again, once more for each queued change", () => {
		const page = setup();
		page.inputs?.advance(1, false);
		const before = page.changes;
		page.touch("pointerdown", { id: 1, ...at(0.5, 0.5) });
		page.touch("pointerup", { id: 1, ...at(0.5, 0.5) });
		expect(page.changes).toBeGreaterThan(before);
		page.inputs?.advance(1, false);
		expect(page.finger(0).slice(2, 4)).toEqual([1, 1]);
		page.inputs?.advance(1, false);
		expect(page.finger(0).slice(2, 4)).toEqual([0, 0]);
		page.inputs?.advance(1, false);
		expect(page.finger(0).slice(2, 4)).toEqual([0, 0]);
	});

	test("a finger's queue is bounded, and a project that draws sees the latest taps", () => {
		const page = setup(["touch.0.pressed"]);
		for (let id = 1; id <= MAX_QUEUED * 3; id++) {
			page.touch("pointerdown", { id, ...at(0.5, 0.5) });
			page.touch("pointerup", { id, ...at(0.5, 0.5) });
		}
		let presses = 0;
		for (let i = 0; i < MAX_QUEUED * 6; i++) {
			page.next();
			presses += page.inputs?.source("touch.0.pressed") ?? 0;
		}
		expect(presses).toBe(MAX_QUEUED / 2);
	});
});
