import type { LiveHost, LiveProvider } from "./provider";

/** How many gamepads a Gamepad can read: `frame-ir`'s `GAMEPADS`. */
export const GAMEPADS = 4;

/** What a gamepad provider reads and listens to: the page's, unless a test gives its own. */
export type GamepadEnv = {
	/**
	 * The gamepads the browser shows (`navigator.getGamepads`), `undefined` when it has no
	 * gamepads. Throws when the page's permissions policy blocks them.
	 */
	list: () => readonly (Gamepad | null)[] | undefined;
	/** Where `gamepadconnected` and `gamepaddisconnected` arrive. */
	target: EventTarget;
	/** The display's frames, which a paused project is watched at. */
	request: (callback: () => void) => number;
	cancel: (handle: number) => void;
};

/** The page's own gamepads and display. */
export const pageGamepads = (): GamepadEnv => ({
	list: () => (typeof navigator.getGamepads === "function" ? navigator.getGamepads() : undefined),
	target: window,
	request: (callback) => requestAnimationFrame(callback),
	cancel: (handle) => {
		cancelAnimationFrame(handle);
	},
});

/** Buttons of the standard mapping, by the name the core gives them (`gamepad.<i>.button.<name>`). */
const BUTTONS: readonly (readonly [string, number])[] = [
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
];

/** The standard mapping's d-pad: up, down, left, right. */
const DPAD = { up: 12, down: 13, left: 14, right: 15 } as const;

/** What a gamepad says, by channel (`left.x`, `button.south`): raw, as the browser gives it, y up. */
function channelsOf(pad: Gamepad): Map<string, number> {
	const out = new Map<string, number>();
	const axis = (i: number) => pad.axes[i] ?? 0;
	const button = (i: number) => pad.buttons[i];
	const held = (i: number) => (button(i)?.pressed ? 1 : 0);
	out.set("connected", 1);
	// Browsers give y down.
	out.set("left.x", axis(0));
	out.set("left.y", 0 - axis(1));
	out.set("right.x", axis(2));
	out.set("right.y", 0 - axis(3));
	out.set("trigger.left", button(6)?.value ?? 0);
	out.set("trigger.right", button(7)?.value ?? 0);
	out.set("dpad.x", held(DPAD.right) - held(DPAD.left));
	out.set("dpad.y", held(DPAD.up) - held(DPAD.down));
	for (const [name, i] of BUTTONS) out.set(`button.${name}`, held(i));
	return out;
}

/** Whether a pad is one a Gamepad reads: connected, and the standard mapping. */
const usable = (pad: Gamepad | null | undefined): pad is Gamepad =>
	pad !== null && pad !== undefined && pad.connected && pad.mapping === "standard";

/** What one look at the gamepads found. */
type Poll = {
	/** What the plan reads of each pad found, by `<index>.<channel>`. */
	values: Map<string, number>;
	/** The indices of the pads the plan reads and didn't find. */
	missing: string[];
	/** Why no pad can be found at all, when that's so. */
	reason: string | undefined;
	/** The values as text, to tell a change from the same pads held still. */
	signature: string;
};

/**
 * The gamepads with the standard mapping, polled once per project frame and only while the plan
 * reads one: no loop runs while the project plays. Browsers hide a gamepad until a button is
 * pressed on it, so the host is told (its `notice`) when a gamepad the plan reads isn't there
 * yet. A project that is paused is watched at the display's rate when the host asks
 * (`pollPaused`), and drawn again when a value the plan reads changed.
 */
export class GamepadProvider implements LiveProvider {
	readonly #changed: () => void;
	readonly #notice: LiveHost["notice"];
	readonly #env: GamepadEnv;
	readonly #pollPaused: boolean;
	/** The pads the plan reads, and the channels of each it reads. */
	readonly #wanted = new Map<number, Set<string>>();
	#shown = new Map<string, number>();
	#frame = Number.NaN;
	#dirty = false;
	#watching: number | undefined;
	/** The values the watch saw last, to tell a change from the same pad held still. */
	#seen = "";
	#told: string | undefined;
	readonly #listening: [string, EventListener][] = [];

	constructor(names: readonly string[], host: LiveHost) {
		this.#changed = host.changed;
		this.#notice = host.notice;
		this.#env = host.gamepads ?? pageGamepads();
		this.#pollPaused = host.pollPaused ?? false;
		for (const name of names) {
			const [device, index, ...channel] = name.split(".");
			const pad = Number(index);
			if (device !== "gamepad" || !Number.isInteger(pad) || pad < 0 || pad >= GAMEPADS)
				continue;
			const channels = this.#wanted.get(pad) ?? new Set<string>();
			channels.add(channel.join("."));
			this.#wanted.set(pad, channels);
		}
		for (const type of ["gamepadconnected", "gamepaddisconnected"]) {
			this.#env.target.addEventListener(type, this.#onPads, { passive: true });
			this.#listening.push([type, this.#onPads]);
		}
		this.#tell(this.#poll());
	}

	value = (name: string): number | undefined => {
		const parts = name.split(".");
		if (parts[0] !== "gamepad" || !this.#wanted.has(Number(parts[1]))) return undefined;
		return this.#shown.get(parts.slice(1).join("."));
	};

	advance(frame: number, playing: boolean) {
		// Pausing draws the frame last played again: the watch starts even though no new reading is due.
		if (playing) this.#unwatch();
		else this.#watch();
		if (frame === this.#frame && !(this.#dirty && !playing)) return;
		this.#frame = frame;
		this.#dirty = false;
		const polled = this.#poll();
		this.#shown = polled.values;
		this.#seen = polled.signature;
		this.#tell(polled);
	}

	stop() {
		for (const [type, handler] of this.#listening) {
			this.#env.target.removeEventListener(type, handler);
		}
		this.#listening.length = 0;
		this.#unwatch();
		if (this.#told !== undefined) this.#notice?.(undefined);
		this.#told = undefined;
	}

	/** What each pad the plan reads says now, keyed by its index and channel, and the pads missing. */
	#poll(): Poll {
		const values = new Map<string, number>();
		const missing: string[] = [];
		let pads: readonly (Gamepad | null)[] | undefined;
		let reason: string | undefined;
		try {
			pads = this.#env.list();
			if (pads === undefined) reason = "This browser has no gamepads.";
		} catch {
			reason = "This page's permissions policy blocks gamepads.";
		}
		for (const [index, channels] of this.#wanted) {
			const pad = pads?.[index];
			if (!usable(pad)) {
				missing.push(index.toString());
				continue;
			}
			for (const [channel, value] of channelsOf(pad))
				if (channels.has(channel)) values.set(`${String(index)}.${channel}`, value);
		}
		const signature = [...values].map(([key, value]) => `${key}=${String(value)}`).join(",");
		return { values, missing, reason, signature };
	}

	/** Tells the host why a pad the plan reads isn't there, or that it's all there. */
	#tell({ missing, reason }: Poll) {
		const message =
			reason ??
			(missing.length === 0
				? undefined
				: missing.length === 1 && missing[0] === "0"
					? "Press a button on the gamepad to start using it."
					: `Press a button on gamepad ${missing.map((i) => String(Number(i) + 1)).join(", ")} to start using ${missing.length === 1 ? "it" : "them"}.`);
		if (message === this.#told) return;
		this.#told = message;
		this.#notice?.(
			message === undefined
				? undefined
				: {
						title: reason === undefined ? "No gamepad found" : "Gamepads unavailable",
						message,
					},
		);
	}

	#onPads = () => {
		this.#dirty = true;
		this.#changed();
	};

	/** While the project is paused, looks at the pads on each frame of the display. */
	#watch() {
		if (!this.#pollPaused || this.#watching !== undefined) return;
		const look = () => {
			this.#watching = this.#env.request(look);
			const polled = this.#poll();
			this.#tell(polled);
			if (polled.signature === this.#seen) return;
			this.#seen = polled.signature;
			this.#dirty = true;
			this.#changed();
		};
		this.#watching = this.#env.request(look);
	}

	#unwatch() {
		if (this.#watching !== undefined) this.#env.cancel(this.#watching);
		this.#watching = undefined;
	}
}
