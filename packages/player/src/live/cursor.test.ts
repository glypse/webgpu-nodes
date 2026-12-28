import { describe, expect, test } from "bun:test";

import { type CursorBox, type CursorEnv, MAX_QUEUED } from "./cursor";
import { startLiveInputs } from "./provider";

const ALL = [
	"cursor.x",
	"cursor.y",
	"cursor.inside",
	"cursor.wheel.x",
	"cursor.wheel.y",
	...["left", "middle", "right"].flatMap((button) =>
		["down", "pressed", "released"].map((state) => `cursor.${button}.${state}`),
	),
];

type PointerInit = {
	x: number;
	y: number;
	buttons?: number;
	primary?: boolean;
	kind?: string;
	related?: unknown;
};

/** A page with a canvas whose picture is `box`, a window of 800 by 600, and a hand-made clock of frames. */
function setup(names: readonly string[] = ALL) {
	const events = new EventTarget();
	const listeners = new Set<string>();
	const add = events.addEventListener.bind(events);
	const remove = events.removeEventListener.bind(events);
	let count = 0;
	events.addEventListener = (type, callback, options) => {
		count += 1;
		listeners.add(type);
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
	// A canvas drawn at half the size it shows at.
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
		/** Moves to the next frame and reads `names`. */
		next(...read: string[]) {
			frame += 1;
			inputs?.advance(frame, true);
			return this.read(...read);
		},
		read(...read: string[]) {
			return read.map((name) => inputs?.source(name));
		},
		pointer(type: string, init: PointerInit) {
			const event = Object.assign(new Event(type), {
				clientX: init.x,
				clientY: init.y,
				buttons: init.buttons ?? 0,
				isPrimary: init.primary ?? true,
				pointerType: init.kind ?? "mouse",
				relatedTarget: init.related ?? null,
			});
			events.dispatchEvent(event);
		},
		/** Over the canvas, unless `at` says where. */
		wheel(deltaX: number, deltaY: number, deltaMode = 0, at = { x: 300, y: 100 }) {
			events.dispatchEvent(
				Object.assign(new Event("wheel"), {
					deltaX,
					deltaY,
					deltaMode,
					clientX: at.x,
					clientY: at.y,
				}),
			);
		},
		blur() {
			events.dispatchEvent(new Event("blur"));
		},
	};
}

const LEFT = ["cursor.left.down", "cursor.left.pressed", "cursor.left.released"];

describe("the cursor provider", () => {
	test("a plan that reads no live value has no provider and no listener", () => {
		const page = setup([]);
		expect(page.inputs).toBeUndefined();
		expect(page.listeners).toBe(0);
	});

	test("only the listeners of the names read are added, and stop removes them", () => {
		const wheel = setup(["cursor.wheel.y"]);
		expect(wheel.listeners).toBe(1);
		wheel.inputs?.stop();
		expect(wheel.listeners).toBe(0);
		const position = setup(["cursor.x"]);
		expect(position.listeners).toBe(6);
		position.inputs?.stop();
		expect(position.listeners).toBe(0);
		expect(position.inputs?.running).toBe(false);
	});

	test("values are undefined, so defaults, until the pointer is seen", () => {
		const page = setup();
		expect(page.next("cursor.x", "cursor.y")).toEqual([undefined, undefined]);
		expect(page.read("cursor.inside", ...LEFT)).toEqual([0, 0, 0, 0]);
	});

	test("the position is UV of the canvas' box, y up, and not clamped", () => {
		const page = setup();
		page.pointer("pointermove", { x: 100, y: 50 });
		expect(page.next("cursor.x", "cursor.y", "cursor.inside")).toEqual([0, 1, 1]);
		page.pointer("pointermove", { x: 300, y: 150 });
		expect(page.next("cursor.x", "cursor.y", "cursor.inside")).toEqual([0.5, 0.5, 1]);
		page.pointer("pointermove", { x: 600, y: 10 });
		const [x, y, inside] = page.next("cursor.x", "cursor.y", "cursor.inside");
		expect(x).toBeCloseTo(1.25);
		expect(y).toBeCloseTo(1.2);
		expect(inside).toBe(0);
		page.pointer("pointermove", { x: 50, y: 400 });
		const [left, below] = page.next("cursor.x", "cursor.y");
		expect(left).toBeCloseTo(-0.125);
		expect(below).toBeCloseTo(-0.75);
	});

	test("inside holds on the box's edges as a canvas does: the far edge is outside", () => {
		const page = setup();
		page.pointer("pointermove", { x: 499, y: 249 });
		expect(page.next("cursor.inside")).toEqual([1]);
		page.pointer("pointermove", { x: 500, y: 249 });
		expect(page.next("cursor.inside")).toEqual([0]);
	});

	test("a pointer that leaves the window is no longer inside, and its position is kept", () => {
		const page = setup();
		page.pointer("pointermove", { x: 300, y: 150 });
		expect(page.next("cursor.inside")).toEqual([1]);
		page.pointer("pointerout", { x: 300, y: 150 });
		expect(page.next("cursor.inside", "cursor.x")).toEqual([0, 0.5]);
		// Moving between elements isn't leaving.
		page.pointer("pointermove", { x: 300, y: 150 });
		page.pointer("pointerout", { x: 300, y: 150, related: {} });
		expect(page.next("cursor.inside")).toEqual([1]);
	});

	test("a drag out of the window and back keeps following, and keeps the last position past it", () => {
		const page = setup();
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
		page.pointer("pointermove", { x: 900, y: 150, buttons: 1 });
		// The browser captured the drag: leaving the window doesn't end it.
		page.pointer("pointerout", { x: 900, y: 150, buttons: 1 });
		const [x, inside, down] = page.next("cursor.x", "cursor.inside", "cursor.left.down");
		expect(x).toBeCloseTo(2);
		expect(inside).toBe(0);
		expect(down).toBe(1);
		page.pointer("pointermove", { x: 400, y: 150, buttons: 1 });
		expect(page.next("cursor.x", "cursor.inside")).toEqual([0.75, 1]);
		page.pointer("pointermove", { x: 1000, y: 150, buttons: 1 });
		page.pointer("pointerup", { x: 1000, y: 150 });
		const [kept, outside, up] = page.next("cursor.x", "cursor.inside", "cursor.left.released");
		expect(kept).toBeCloseTo(2.25);
		expect(outside).toBe(0);
		expect(up).toBe(1);
		page.pointer("pointermove", { x: 400, y: 150 });
		expect(page.next("cursor.x", "cursor.inside")).toEqual([0.75, 1]);
	});

	test("a press and release within one frame show as down and pressed, then as released", () => {
		const page = setup();
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
		page.pointer("pointerup", { x: 300, y: 150 });
		expect(page.next(...LEFT)).toEqual([1, 1, 0]);
		expect(page.next(...LEFT)).toEqual([0, 0, 1]);
		expect(page.next(...LEFT)).toEqual([0, 0, 0]);
	});

	test("two quick clicks between frames are two presses, one after the other", () => {
		const page = setup();
		for (let i = 0; i < 2; i++) {
			page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
			page.pointer("pointerup", { x: 300, y: 150 });
		}
		expect(page.next(...LEFT)).toEqual([1, 1, 0]);
		expect(page.next(...LEFT)).toEqual([0, 0, 1]);
		expect(page.next(...LEFT)).toEqual([1, 1, 0]);
		expect(page.next(...LEFT)).toEqual([0, 0, 1]);
		expect(page.next(...LEFT)).toEqual([0, 0, 0]);
	});

	test("a held button stays down over frames and is pressed on one only", () => {
		const page = setup();
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
		expect(page.next(...LEFT)).toEqual([1, 1, 0]);
		expect(page.next(...LEFT)).toEqual([1, 0, 0]);
		expect(page.next(...LEFT)).toEqual([1, 0, 0]);
		page.pointer("pointerup", { x: 300, y: 150 });
		expect(page.next(...LEFT)).toEqual([0, 0, 1]);
	});

	test("a button pressed while another is held comes as a move with buttons, and is told apart", () => {
		const page = setup();
		const right = ["cursor.right.down", "cursor.right.pressed", "cursor.right.released"];
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
		page.next();
		page.pointer("pointermove", { x: 300, y: 150, buttons: 3 });
		expect(page.next(...LEFT, ...right)).toEqual([1, 0, 0, 1, 1, 0]);
		page.pointer("pointermove", { x: 300, y: 150, buttons: 1 });
		expect(page.next(...LEFT, ...right)).toEqual([1, 0, 0, 0, 0, 1]);
		page.pointer("pointermove", { x: 300, y: 150, buttons: 5 });
		expect(page.next("cursor.middle.down", "cursor.middle.pressed")).toEqual([1, 1]);
	});

	test("a cancel or a blur releases what is down", () => {
		const page = setup();
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 3 });
		page.next();
		page.pointer("pointercancel", { x: 300, y: 150 });
		expect(page.next(...LEFT, "cursor.right.released")).toEqual([0, 0, 1, 1]);
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
		page.next();
		page.blur();
		expect(page.next(...LEFT)).toEqual([0, 0, 1]);
		// A second blur has nothing to release.
		page.blur();
		expect(page.next(...LEFT)).toEqual([0, 0, 0]);
	});

	test("only the primary pointer counts", () => {
		const page = setup();
		page.pointer("pointermove", { x: 300, y: 150 });
		page.pointer("pointerdown", { x: 400, y: 200, buttons: 1, primary: false });
		expect(page.next("cursor.x", ...LEFT)).toEqual([0.5, 0, 0, 0]);
	});

	test("a finger is inside only while it touches", () => {
		const page = setup();
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 1, kind: "touch" });
		expect(page.next("cursor.inside", "cursor.left.down")).toEqual([1, 1]);
		page.pointer("pointerup", { x: 300, y: 150, kind: "touch" });
		expect(page.next("cursor.inside", "cursor.left.released", "cursor.x")).toEqual([0, 1, 0.5]);
	});

	test("the wheel sums between frames, in canvas pixels with y up, and is 0 after", () => {
		const page = setup();
		page.wheel(4, -10);
		page.wheel(4, -10);
		// The canvas is drawn at half the size it shows at.
		expect(page.next("cursor.wheel.x", "cursor.wheel.y")).toEqual([4, 10]);
		expect(page.next("cursor.wheel.x", "cursor.wheel.y")).toEqual([0, 0]);
	});

	test("a press or a wheel movement outside the canvas is the page's, not the project's", () => {
		const page = setup();
		page.wheel(4, -10, 0, { x: 20, y: 100 });
		page.pointer("pointerdown", { x: 20, y: 100, buttons: 1 });
		expect(page.next(...LEFT, "cursor.wheel.y")).toEqual([0, 0, 0, 0]);
		// Dragged onto the canvas, it is still the page's; a button pressed there counts.
		page.pointer("pointermove", { x: 300, y: 100, buttons: 1 });
		expect(page.next(...LEFT)).toEqual([0, 0, 0]);
		page.pointer("pointermove", { x: 300, y: 100, buttons: 3 });
		expect(page.next(...LEFT, "cursor.right.pressed")).toEqual([0, 0, 0, 1]);
		page.pointer("pointerup", { x: 300, y: 100, buttons: 0 });
		expect(page.next(...LEFT, "cursor.right.released")).toEqual([0, 0, 0, 1]);
		page.pointer("pointerdown", { x: 300, y: 100, buttons: 1 });
		expect(page.next(...LEFT)).toEqual([1, 1, 0]);
	});

	test("wheel lines and pages are pixels too", () => {
		const page = setup();
		page.wheel(0, 1, 1);
		expect(page.next("cursor.wheel.y")).toEqual([-8]);
		// A page is the canvas' height: 200 client pixels, 100 canvas pixels.
		page.wheel(0, -1, 2);
		expect(page.next("cursor.wheel.y")).toEqual([100]);
	});

	test("the position follows the canvas' box at the frame, not at the event: a page scrolled under a still pointer", () => {
		const page = setup();
		page.pointer("pointermove", { x: 300, y: 150 });
		expect(page.next("cursor.x", "cursor.y")).toEqual([0.5, 0.5]);
		page.page.box = { left: 100, top: -50, width: 400, height: 200 };
		expect(page.next("cursor.x", "cursor.y")).toEqual([0.5, 0]);
		page.page.box = { left: 100, top: 250, width: 400, height: 200 };
		expect(page.next("cursor.inside", "cursor.y")).toEqual([0, 1.5]);
		page.page.box = undefined;
		page.next();
		// A canvas without a size says nothing new: the last values stay.
		expect(page.read("cursor.y")).toEqual([1.5]);
	});

	test("a frame drawn again shows the same values, and a change since shows the next ones", () => {
		const page = setup();
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
		page.pointer("pointerup", { x: 300, y: 150 });
		page.inputs?.advance(7, true);
		expect(page.read(...LEFT)).toEqual([1, 1, 0]);
		// The same frame drawn again, by a resize or for a second renderer, playing or not.
		page.inputs?.advance(7, true);
		page.inputs?.advance(7, false);
		expect(page.read(...LEFT)).toEqual([1, 1, 0]);
		// A pointer that moved meanwhile doesn't change a playing frame drawn again.
		page.pointer("pointermove", { x: 310, y: 150 });
		page.inputs?.advance(7, true);
		expect(page.read(...LEFT, "cursor.x")).toEqual([1, 1, 0, 0.5]);
		// Paused, it does, and the next change in the queue shows with it.
		page.inputs?.advance(7, false);
		expect(page.read(...LEFT, "cursor.x")).toEqual([0, 0, 1, 0.525]);
		page.inputs?.advance(7, false);
		expect(page.read(...LEFT)).toEqual([0, 0, 0]);
	});

	test("a paused project is told of a change to what it reads, until every change has shown and gone", () => {
		const page = setup(["cursor.x", "cursor.left.pressed"]);
		page.pointer("pointermove", { x: 300, y: 150 });
		expect(page.changes).toBe(1);
		page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
		page.pointer("pointerup", { x: 300, y: 150 });
		expect(page.changes).toBe(3);
		// Each frame shows one change: after the press, the release is still to show.
		page.inputs?.advance(1, false);
		expect(page.changes).toBe(4);
		// After the release, a frame at rest, and no more.
		page.inputs?.advance(1, false);
		expect(page.changes).toBe(5);
		page.inputs?.advance(1, false);
		expect(page.changes).toBe(5);
		// Not a change to anything it reads.
		page.pointer("pointermove", { x: 300, y: 150 });
		page.pointer("pointermove", { x: 300, y: 150, buttons: 0 });
		expect(page.changes).toBe(5);
	});

	test("a project that reads only a button isn't told of moves", () => {
		const page = setup(["cursor.left.down"]);
		page.pointer("pointermove", { x: 300, y: 150 });
		page.pointer("pointermove", { x: 310, y: 150 });
		expect(page.changes).toBe(0);
		page.pointer("pointerdown", { x: 310, y: 150, buttons: 1 });
		expect(page.changes).toBe(1);
	});

	test("a project that reads only inside is told when it enters or leaves the box", () => {
		const page = setup(["cursor.inside"]);
		page.pointer("pointermove", { x: 10, y: 10 });
		page.next();
		expect(page.changes).toBe(0);
		page.pointer("pointermove", { x: 20, y: 10 });
		expect(page.changes).toBe(0);
		page.pointer("pointermove", { x: 300, y: 150 });
		expect(page.changes).toBe(1);
		page.next();
		page.pointer("pointermove", { x: 301, y: 150 });
		expect(page.changes).toBe(1);
	});

	test("changes queued while nothing is drawn are bounded, and what is left still alternates", () => {
		const page = setup();
		for (let i = 0; i < MAX_QUEUED * 3; i++) {
			page.pointer("pointerdown", { x: 300, y: 150, buttons: 1 });
			page.pointer("pointerup", { x: 300, y: 150 });
		}
		let presses = 0;
		let last = 0;
		for (let i = 0; i < MAX_QUEUED * 6; i++) {
			const [down, pressed, released] = page.next(...LEFT);
			if (pressed === 1) {
				presses += 1;
				expect(last).not.toBe(1);
			}
			if (released === 1) expect(last).toBe(1);
			last = down ?? 0;
		}
		expect(presses).toBe(MAX_QUEUED / 2);
		expect(last).toBe(0);
	});
});
