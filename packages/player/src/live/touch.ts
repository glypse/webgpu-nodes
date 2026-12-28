import { type CursorBox, pageEnv } from "./cursor";
import type { LiveHost, LiveProvider } from "./provider";
import { ChangeQueue } from "./queue";

/** How many fingers a Touch can follow: `frame-ir`'s `TOUCH_FINGERS`. */
export const FINGERS = 10;

/** A finger as the page sees it. */
type Finger = {
	/** Client pixels. */
	x: number;
	y: number;
	pressure: number;
	/** New for each landing, counting up from 1. */
	id: number;
};

/** One change of a finger, as it was when it happened. */
type Change = Finger & { down: boolean };

/** What a Touch says of one finger at one frame. */
type Shown = {
	x: number | undefined;
	y: number | undefined;
	down: number;
	pressed: number;
	pressure: number;
	id: number;
};

const blank = (): Shown => ({
	x: undefined,
	y: undefined,
	down: 0,
	pressed: 0,
	pressure: 0,
	id: 0,
});

/** The finger number of a live name (`touch.3.x`), and its channel. */
function parse(name: string): { index: number; channel: string } | undefined {
	const parts = name.split(".");
	const index = Number(parts[1]);
	if (parts[0] !== "touch" || !Number.isInteger(index) || index < 0 || index >= FINGERS)
		return undefined;
	return { index, channel: parts.slice(2).join(".") };
}

/**
 * The fingers on the screen, all of them: one lands on the lowest free index and keeps it until
 * it lifts, with an id of its own. A finger counts only when it lands on the canvas; one that
 * landed elsewhere is the page's. The listeners are the cursor's: on the window, passive,
 * before the page, with nothing captured. What the page does with a finger is up to its
 * `touch-action`: when the browser starts to scroll, it cancels the finger, which lifts it here.
 *
 * Landings and lifts are queued as they happen, one shown for each finger in each frame, as the
 * cursor's buttons are, so a tap shorter than a frame still shows. A new finger at an index
 * whose lift no frame has shown waits behind it.
 */
export class TouchProvider implements LiveProvider {
	readonly #canvas: LiveHost["canvas"];
	readonly #changed: () => void;
	readonly #env: NonNullable<LiveHost["env"]>;
	/** What each finger index is asked for: its channels. Indices nobody reads aren't queued. */
	readonly #wanted = new Map<number, ReadonlySet<string>>();
	readonly #wantsCount: boolean;
	/** The pointer ids of the fingers that count, by their index. */
	readonly #pointers = new Map<number, number>();
	/** The pointer ids of the fingers that landed elsewhere, until they lift. */
	readonly #elsewhere = new Set<number>();
	/** The last finger at each index, down or lifted. */
	readonly #last: (Finger | undefined)[] = Array.from({ length: FINGERS }, () => undefined);
	readonly #queues = Array.from({ length: FINGERS }, () => new ChangeQueue<Change>());
	readonly #shown = Array.from({ length: FINGERS }, blank);
	#count = 0;
	#shownCount = 0;
	#nextId = 1;
	#frame = Number.NaN;
	#dirty = false;
	readonly #listening: [string, EventListener][] = [];

	constructor(names: readonly string[], host: LiveHost) {
		this.#canvas = host.canvas;
		this.#changed = host.changed;
		this.#env = host.env ?? pageEnv();
		const wanted = new Map<number, Set<string>>();
		for (const name of names) {
			const finger = parse(name);
			if (finger)
				wanted.set(
					finger.index,
					(wanted.get(finger.index) ?? new Set()).add(finger.channel),
				);
		}
		for (const [index, channels] of wanted) this.#wanted.set(index, channels);
		this.#wantsCount = names.includes("touch.count");
		for (const type of ["pointerdown", "pointermove", "pointerup", "pointercancel"]) {
			this.#listen(type, this.#pointer);
		}
		this.#listen("blur", this.#blur);
	}

	value = (name: string): number | undefined => {
		if (name === "touch.count") return this.#wantsCount ? this.#shownCount : undefined;
		const finger = parse(name);
		const shown = finger && this.#shown[finger.index];
		if (!finger || !shown || !this.#wanted.has(finger.index)) return undefined;
		switch (finger.channel) {
			case "x":
				return shown.x;
			case "y":
				return shown.y;
			case "down":
			case "pressed":
			case "pressure":
			case "id":
				return shown[finger.channel];
			default:
				return undefined;
		}
	};

	advance(frame: number, playing: boolean) {
		if (frame === this.#frame && !(this.#dirty && !playing)) return;
		this.#frame = frame;
		this.#dirty = false;
		const box = this.#boxNow();
		let more = false;
		for (const [index, channels] of this.#wanted) {
			const queue = this.#queues[index];
			const shown = this.#shown[index];
			if (!queue || !shown) continue;
			const change = queue.shift();
			// What the finger is now, unless a later change of this index is still to be shown.
			const finger = queue.length > 0 ? change : this.#last[index];
			if (change) shown.down = change.down ? 1 : 0;
			shown.pressed = change?.down === true ? 1 : 0;
			shown.pressure = shown.down === 1 ? (finger?.pressure ?? 0) : 0;
			shown.id = finger?.id ?? 0;
			if (finger && box && (channels.has("x") || channels.has("y"))) {
				shown.x = (finger.x - box.left) / box.width;
				shown.y = 1 - (finger.y - box.top) / box.height;
			}
			more ||= change !== undefined || queue.length > 0;
		}
		// Never fewer than the fingers this frame shows down, whichever have lifted since.
		let shownDown = 0;
		for (const shown of this.#shown) shownDown += shown.down;
		this.#shownCount = Math.max(this.#count, shownDown);
		// A paused project draws once more for each change still queued, and once more after the last.
		if (more && !playing) this.#touch();
	}

	stop() {
		for (const [type, handler] of this.#listening) {
			this.#env.target.removeEventListener(type, handler, { capture: true });
		}
		this.#listening.length = 0;
		for (const queue of this.#queues) queue.clear();
	}

	#listen(type: string, handler: EventListener) {
		this.#env.target.addEventListener(type, handler, { capture: true, passive: true });
		this.#listening.push([type, handler]);
	}

	#boxNow(): CursorBox | undefined {
		const canvas = this.#canvas();
		return canvas ? this.#env.box(canvas) : undefined;
	}

	#touch() {
		this.#dirty = true;
		this.#changed();
	}

	#pointer: EventListener = (given) => {
		const event = given as PointerEvent;
		if (event.pointerType !== "touch") return;
		const id = event.pointerId;
		const at = { x: event.clientX, y: event.clientY };
		if (event.type === "pointerdown") {
			const index = this.#landing(at);
			if (index === undefined) this.#elsewhere.add(id);
			else this.#land(index, id, at, event.pressure);
			return;
		}
		if (this.#elsewhere.has(id)) {
			if (event.type !== "pointermove") this.#elsewhere.delete(id);
			return;
		}
		const index = [...this.#pointers].find(([, pointer]) => pointer === id)?.[0];
		if (index === undefined) return;
		if (event.type === "pointermove") this.#move(index, at, event.pressure);
		else this.#lift(index, at);
	};

	/** The index a finger landing at `at` takes, `undefined` when it isn't on the canvas or all are taken. */
	#landing(at: { x: number; y: number }): number | undefined {
		const box = this.#boxNow();
		if (
			!box ||
			at.x < box.left ||
			at.x >= box.left + box.width ||
			at.y < box.top ||
			at.y >= box.top + box.height
		)
			return undefined;
		for (let index = 0; index < FINGERS; index++) if (!this.#pointers.has(index)) return index;
		return undefined;
	}

	#land(index: number, pointer: number, at: { x: number; y: number }, pressure: number) {
		const finger: Finger = { ...at, pressure, id: this.#nextId++ };
		this.#pointers.set(index, pointer);
		this.#last[index] = finger;
		this.#count += 1;
		if (this.#wanted.has(index)) this.#queues[index]?.push({ ...finger, down: true });
		if (this.#wanted.has(index) || this.#wantsCount) this.#touch();
	}

	#move(index: number, at: { x: number; y: number }, pressure: number) {
		const finger = this.#last[index];
		if (!finger) return;
		const channels = this.#wanted.get(index);
		const moved = finger.x !== at.x || finger.y !== at.y || finger.pressure !== pressure;
		finger.x = at.x;
		finger.y = at.y;
		finger.pressure = pressure;
		if (moved && channels) this.#touch();
	}

	#lift(index: number, at?: { x: number; y: number }) {
		const finger = this.#last[index];
		this.#pointers.delete(index);
		if (!finger) return;
		if (at) {
			finger.x = at.x;
			finger.y = at.y;
		}
		finger.pressure = 0;
		this.#count -= 1;
		if (this.#wanted.has(index)) this.#queues[index]?.push({ ...finger, down: false });
		if (this.#wanted.has(index) || this.#wantsCount) this.#touch();
	}

	#blur = () => {
		for (const index of [...this.#pointers.keys()]) this.#lift(index);
		this.#elsewhere.clear();
	};
}
