import { describe, expect, test } from "bun:test";

import type { GamepadEnv } from "./gamepad";
import { type LiveNotice, startLiveInputs } from "./provider";

const CHANNELS = [
	"connected",
	"left.x",
	"left.y",
	"right.x",
	"right.y",
	"trigger.left",
	"trigger.right",
	"dpad.x",
	"dpad.y",
	...[
		"south",
		"east",
		"west",
		"north",
		"leftbumper",
		"rightbumper",
		"select",
		"start",
		"leftstick",
		"rightstick",
	].map((b) => `button.${b}`),
];
const names = (index: number) => CHANNELS.map((c) => `gamepad.${String(index)}.${c}`);

type PadInit = {
	axes?: number[];
	held?: number[];
	triggers?: [number, number];
	mapping?: string;
	connected?: boolean;
};

/** A gamepad as the browser reports it: 17 buttons of the standard mapping. */
function pad(init: PadInit = {}): Gamepad {
	const buttons = Array.from({ length: 17 }, (_, i) => ({
		pressed: init.held?.includes(i) ?? false,
		touched: false,
		value: init.held?.includes(i) ? 1 : 0,
	}));
	if (init.triggers) {
		for (const [k, i] of [6, 7].entries()) {
			buttons[i] = {
				pressed: (init.triggers[k] ?? 0) > 0.5,
				touched: false,
				value: init.triggers[k] ?? 0,
			};
		}
	}
	return {
		axes: init.axes ?? [0, 0, 0, 0],
		buttons,
		connected: init.connected ?? true,
		mapping: init.mapping ?? "standard",
	} as unknown as Gamepad;
}

/** Pages with gamepads that come and go, and a display that frames are asked of by hand. */
function setup(wanted: readonly string[] = [...names(0), ...names(1)], pollPaused = false) {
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
	const state = {
		pads: [] as (Gamepad | null)[],
		supported: true,
		blocked: false,
		polls: 0,
		frames: new Map<number, () => void>(),
		nextFrame: 1,
		notices: [] as (LiveNotice | undefined)[],
		changes: 0,
	};
	const env: GamepadEnv = {
		target: events,
		list: () => {
			state.polls += 1;
			if (state.blocked) throw new DOMException("blocked", "SecurityError");
			return state.supported ? state.pads : undefined;
		},
		request: (callback) => {
			const handle = state.nextFrame++;
			state.frames.set(handle, callback);
			return handle;
		},
		cancel: (handle) => {
			state.frames.delete(handle);
		},
	};
	const inputs = startLiveInputs(wanted, {
		canvas: () => undefined,
		changed: () => {
			state.changes += 1;
		},
		gamepads: env,
		pollPaused,
		notice: (notice) => state.notices.push(notice),
	});
	let frame = 0;
	return {
		state,
		inputs,
		get listeners() {
			return count;
		},
		next(playing = true) {
			frame += 1;
			inputs?.advance(frame, playing);
		},
		read: (...read: string[]) => read.map((name) => inputs?.source(name)),
		/** One frame of the display: what is watching a paused project looks once. */
		display() {
			const callbacks = [...state.frames.values()];
			state.frames.clear();
			for (const callback of callbacks) callback();
		},
		connect() {
			events.dispatchEvent(new Event("gamepadconnected"));
		},
	};
}

describe("the gamepad provider", () => {
	test("a plan that reads no gamepad value has no provider and no listener", () => {
		const page = setup([]);
		expect(page.inputs).toBeUndefined();
		expect(page.listeners).toBe(0);
		expect(page.state.polls).toBe(0);
	});

	test("stop removes the listeners and withdraws the notice", () => {
		const page = setup(names(0));
		expect(page.listeners).toBe(2);
		expect(page.state.notices).toHaveLength(1);
		page.inputs?.stop();
		expect(page.listeners).toBe(0);
		expect(page.state.notices.at(-1)).toBeUndefined();
	});

	test("a standard pad's sticks are y up, its triggers 0 to 1, its d-pad -1, 0 or 1 with y up", () => {
		const page = setup();
		page.state.pads = [pad({ axes: [0.5, 1, -0.25, -1], triggers: [0.25, 1], held: [12, 15] })];
		page.next();
		expect(
			page.read(
				"gamepad.0.connected",
				"gamepad.0.left.x",
				"gamepad.0.left.y",
				"gamepad.0.right.x",
				"gamepad.0.right.y",
				"gamepad.0.trigger.left",
				"gamepad.0.trigger.right",
				"gamepad.0.dpad.x",
				"gamepad.0.dpad.y",
			),
		).toEqual([1, 0.5, -1, -0.25, 1, 0.25, 1, 1, 1]);
		page.state.pads = [pad({ held: [13, 14] })];
		page.next();
		expect(page.read("gamepad.0.dpad.x", "gamepad.0.dpad.y")).toEqual([-1, -1]);
		// A stick at rest is zero, not minus zero.
		expect(Object.is(page.read("gamepad.0.left.y")[0], 0)).toBe(true);
	});

	test("each button is read by its position on the standard mapping", () => {
		const page = setup();
		const buttons = [
			["south", 0],
			["east", 1],
			["west", 2],
			["north", 3],
			["leftbumper", 4],
			["rightbumper", 5],
			["select", 8],
			["start", 9],
			["leftstick", 10],
			["rightstick", 11],
		] as const;
		for (const [name, index] of buttons) {
			page.state.pads = [pad({ held: [index] })];
			page.next();
			const all = buttons.map(([other]) => page.read(`gamepad.0.button.${other}`)[0]);
			expect(all.filter((v) => v === 1)).toHaveLength(1);
			expect(page.read(`gamepad.0.button.${name}`)).toEqual([1]);
		}
	});

	test("the pad the index picks is the one read, and others are not connected", () => {
		const page = setup();
		page.state.pads = [null, pad({ held: [0] })];
		page.next();
		expect(page.read("gamepad.0.connected", "gamepad.0.button.south")).toEqual([
			undefined,
			undefined,
		]);
		expect(page.read("gamepad.1.connected", "gamepad.1.button.south")).toEqual([1, 1]);
	});

	test("a pad without the standard mapping, or disconnected, counts as not connected", () => {
		const page = setup(names(0));
		page.state.pads = [pad({ mapping: "", held: [0] })];
		page.next();
		expect(page.read("gamepad.0.connected", "gamepad.0.button.south")).toEqual([
			undefined,
			undefined,
		]);
		page.state.pads = [pad({ connected: false, held: [0] })];
		page.next();
		expect(page.read("gamepad.0.connected")).toEqual([undefined]);
	});

	test("an index the plan doesn't read gives nothing, and a name that isn't a gamepad's neither", () => {
		const page = setup(names(0));
		page.state.pads = [pad(), pad({ held: [0] })];
		page.next();
		expect(page.read("gamepad.1.button.south", "gamepad.7.connected", "cursor.x")).toEqual([
			undefined,
			undefined,
			undefined,
		]);
	});

	test("it polls once for a frame, and a frame drawn again while playing takes no new reading", () => {
		const page = setup(names(0));
		const base = page.state.polls;
		page.state.pads = [pad({ held: [0] })];
		page.inputs?.advance(1, true);
		page.inputs?.advance(1, true);
		page.inputs?.advance(1, true);
		expect(page.state.polls - base).toBe(1);
		page.state.pads = [pad()];
		page.inputs?.advance(1, true);
		expect(page.read("gamepad.0.button.south")).toEqual([1]);
		page.inputs?.advance(2, true);
		expect(page.read("gamepad.0.button.south")).toEqual([0]);
	});

	test("playing, no loop of its own runs", () => {
		const page = setup(names(0), true);
		page.state.pads = [pad()];
		page.next(true);
		page.next(true);
		expect(page.state.frames.size).toBe(0);
	});

	test("paused, it looks at the display's rate and draws again when a value changed", () => {
		const page = setup(names(0), true);
		page.state.pads = [pad()];
		page.next(false);
		expect(page.state.frames.size).toBe(1);
		const changes = page.state.changes;
		page.display();
		page.display();
		expect(page.state.changes).toBe(changes);
		page.state.pads = [pad({ held: [0], axes: [1, 0, 0, 0] })];
		page.display();
		expect(page.state.changes).toBe(changes + 1);
		// The redraw takes the new values; the same pad held still then draws nothing more.
		page.inputs?.advance(1, false);
		expect(page.read("gamepad.0.button.south", "gamepad.0.left.x")).toEqual([1, 1]);
		page.display();
		expect(page.state.changes).toBe(changes + 1);
	});

	test("paused, a control the plan doesn't read draws nothing", () => {
		const page = setup(["gamepad.0.button.south"], true);
		page.state.pads = [pad()];
		page.next(false);
		const changes = page.state.changes;
		page.state.pads = [pad({ held: [1], axes: [1, 0, 0, 0] })];
		page.display();
		expect(page.state.changes).toBe(changes);
		page.state.pads = [pad({ held: [0] })];
		page.display();
		expect(page.state.changes).toBe(changes + 1);
	});

	test("paused without asking to watch, nothing polls by itself", () => {
		const page = setup(names(0), false);
		page.state.pads = [pad()];
		page.next(false);
		expect(page.state.frames.size).toBe(0);
	});

	test("playing again ends the watch, and stop ends it too", () => {
		const page = setup(names(0), true);
		page.state.pads = [pad()];
		page.next(false);
		expect(page.state.frames.size).toBe(1);
		page.next(true);
		expect(page.state.frames.size).toBe(0);
		page.next(false);
		expect(page.state.frames.size).toBe(1);
		page.inputs?.stop();
		expect(page.state.frames.size).toBe(0);
	});

	test("once stopped, a frame drawn later takes no reading and keeps the last values", () => {
		const page = setup(names(0));
		page.state.pads = [pad({ held: [0] })];
		page.next(true);
		page.inputs?.stop();
		page.state.pads = [pad()];
		page.next(true);
		expect(page.read("gamepad.0.button.south")).toEqual([1]);
	});

	test("pausing draws the frame last played again, and the watch starts then", () => {
		const page = setup(names(0), true);
		page.state.pads = [pad()];
		page.inputs?.advance(5, true);
		expect(page.state.frames.size).toBe(0);
		page.inputs?.advance(5, false);
		expect(page.state.frames.size).toBe(1);
	});

	test("a pad connecting draws a paused project again", () => {
		const page = setup(names(0));
		const changes = page.state.changes;
		page.connect();
		expect(page.state.changes).toBe(changes + 1);
	});

	test("the notice asks for a button press while a pad the plan reads is hidden, and withdraws it", () => {
		const page = setup(names(0));
		expect(page.state.notices).toEqual([
			{
				title: "No gamepad found",
				message: "Press a button on the gamepad to start using it.",
			},
		]);
		page.next();
		expect(page.state.notices).toHaveLength(1);
		page.state.pads = [pad()];
		page.connect();
		page.next(false);
		expect(page.state.notices.at(-1)).toBeUndefined();
		expect(page.state.notices).toHaveLength(2);
	});

	test("the notice names the other pads by their number", () => {
		const page = setup([...names(0), ...names(2)]);
		page.state.pads = [pad()];
		page.next();
		expect(page.state.notices.at(-1)?.message).toBe(
			"Press a button on gamepad 3 to start using it.",
		);
	});

	test("the notice says when the browser has no gamepads, and when the page's policy blocks them", () => {
		const none = setup(names(0));
		none.state.supported = false;
		none.next();
		expect(none.state.notices.at(-1)?.message).toBe("This browser has no gamepads.");
		const blocked = setup(names(0));
		blocked.state.blocked = true;
		blocked.next();
		expect(blocked.state.notices.at(-1)?.message).toBe(
			"This page's permissions policy blocks gamepads.",
		);
	});
});
