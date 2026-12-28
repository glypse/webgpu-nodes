import type { LiveHost, LiveProvider } from "./provider";

/** The canvas' picture as it is laid out in the page, in client pixels. */
export type CursorBox = { left: number; top: number; width: number; height: number };

/** What the cursor provider listens to and measures with: the page's, unless a test gives its own. */
export type CursorEnv = {
	/** Where the pointer and wheel events arrive. */
	target: EventTarget;
	/** The window's size in client pixels. */
	size: () => { width: number; height: number };
	/** Where the canvas' picture is, `undefined` when it has no size. */
	box: (canvas: HTMLCanvasElement) => CursorBox | undefined;
};

/** The cursor's buttons in the order of the core's names, and their bits in `PointerEvent.buttons`. */
const BUTTONS = [
	{ name: "left", bit: 1 },
	{ name: "middle", bit: 4 },
	{ name: "right", bit: 2 },
] as const;

/** What a button reports, as the last part of its live name. */
const STATES = ["down", "pressed", "released"] as const;

/**
 * The most button changes kept per button while the project draws nothing (paused, or off screen).
 * Past it the two oldest go: changes alternate, so what's left still does, and a drawing project
 * sees the latest ones.
 */
export const MAX_QUEUED = 64;

/** Pixels a wheel "line" and "page" step stands for, when the browser reports them. */
const LINE_PIXELS = 16;

const pixels = (value: string) => Number.parseFloat(value) || 0;

/**
 * The part of the canvas that shows the picture: inside its border and padding, scaled by any CSS
 * transform, and placed by `object-fit` and `object-position`.
 */
function pageBox(canvas: HTMLCanvasElement): CursorBox | undefined {
	const rect = canvas.getBoundingClientRect();
	const style = getComputedStyle(canvas);
	const scaleX = canvas.offsetWidth > 0 ? rect.width / canvas.offsetWidth : 1;
	const scaleY = canvas.offsetHeight > 0 ? rect.height / canvas.offsetHeight : 1;
	const left = (pixels(style.borderLeftWidth) + pixels(style.paddingLeft)) * scaleX;
	const top = (pixels(style.borderTopWidth) + pixels(style.paddingTop)) * scaleY;
	const width =
		rect.width - left - (pixels(style.borderRightWidth) + pixels(style.paddingRight)) * scaleX;
	const height =
		rect.height -
		top -
		(pixels(style.borderBottomWidth) + pixels(style.paddingBottom)) * scaleY;
	if (!(width > 0 && height > 0)) return undefined;
	let box = { left: rect.left + left, top: rect.top + top, width, height };
	const fit = style.objectFit;
	if (fit === "fill" || canvas.width === 0 || canvas.height === 0) return box;
	const contain = Math.min(width / canvas.width, height / canvas.height);
	const factor =
		fit === "contain"
			? contain
			: fit === "cover"
				? Math.max(width / canvas.width, height / canvas.height)
				: fit === "none"
					? scaleX
					: fit === "scale-down"
						? Math.min(contain, scaleX)
						: undefined;
	if (factor === undefined) return box;
	const [px = "50%", py = "50%"] = style.objectPosition.split(" ");
	const place = (position: string, room: number, scale: number) =>
		position.endsWith("%") ? (room * pixels(position)) / 100 : pixels(position) * scale;
	const shown = { width: canvas.width * factor, height: canvas.height * factor };
	box = {
		left: box.left + place(px, width - shown.width, scaleX),
		top: box.top + place(py, height - shown.height, scaleY),
		...shown,
	};
	return box;
}

const pageEnv = (): CursorEnv => ({
	target: window,
	size: () => ({ width: window.innerWidth, height: window.innerHeight }),
	box: pageBox,
});

/** What the cursor says at one frame. */
type Frame = {
	x: number | undefined;
	y: number | undefined;
	inside: number;
	wheelX: number;
	wheelY: number;
	down: number[];
	pressed: number[];
	released: number[];
};

/**
 * The cursor: the primary pointer, whatever it is (mouse, pen, first finger), seen on the window,
 * so it goes on outside the canvas and, while a drag is captured by the browser, outside the
 * window; the last position is kept after it. A press or a wheel movement counts only over the
 * canvas, as the rest is meant for the page; a press that counts lasts until its release, wherever. The listeners are passive and see events before the
 * page does: the page's own use of the pointer is untouched, and nothing is captured.
 *
 * A button change is queued as it happens and shows on the frames that follow, one for each
 * button at most: a press and release within a frame show as `down` and `pressed`, then as
 * `released`; two clicks between frames show as two presses, in order.
 */
export class CursorProvider implements LiveProvider {
	readonly #canvas: LiveHost["canvas"];
	readonly #changed: () => void;
	readonly #env: CursorEnv;
	readonly #readers = new Map<string, () => number | undefined>();
	readonly #wantsPosition: boolean;
	readonly #wantsInside: boolean;
	readonly #wantsWheel: boolean;
	readonly #wantsButtons: boolean;
	/** The last position of the primary pointer in client pixels, `undefined` before it was seen. */
	#at: { x: number; y: number } | undefined;
	/** Whether the pointer is in the window and hovering or touching. */
	#present = false;
	/** The buttons down now, as `PointerEvent.buttons` bits: those pressed over the canvas. */
	#mask = 0;
	/** The buttons held that were pressed elsewhere, on the page's own content, which don't count. */
	#elsewhere = 0;
	/** The changes of each button not shown yet: `true` for a press, `false` for a release. */
	readonly #queues: boolean[][] = BUTTONS.map(() => []);
	/** The buttons the last frame showed as down. */
	readonly #shownDown = BUTTONS.map(() => false);
	/** Wheel movement since the last frame, in client pixels, y up. */
	#wheel = { x: 0, y: 0 };
	#frame = Number.NaN;
	#dirty = false;
	#shown: Frame = {
		x: undefined,
		y: undefined,
		inside: 0,
		wheelX: 0,
		wheelY: 0,
		down: [0, 0, 0],
		pressed: [0, 0, 0],
		released: [0, 0, 0],
	};
	readonly #listening: [string, EventListener][] = [];

	constructor(names: readonly string[], host: LiveHost) {
		this.#canvas = host.canvas;
		this.#changed = host.changed;
		this.#env = host.env ?? pageEnv();
		const read = (name: string, reader: () => number | undefined) => {
			if (names.includes(name)) this.#readers.set(name, reader);
		};
		read("cursor.x", () => this.#shown.x);
		read("cursor.y", () => this.#shown.y);
		read("cursor.inside", () => this.#shown.inside);
		read("cursor.wheel.x", () => this.#shown.wheelX);
		read("cursor.wheel.y", () => this.#shown.wheelY);
		for (const [i, { name }] of BUTTONS.entries()) {
			for (const state of STATES) {
				read(`cursor.${name}.${state}`, () => this.#shown[state][i]);
			}
		}
		this.#wantsPosition = names.includes("cursor.x") || names.includes("cursor.y");
		this.#wantsInside = names.includes("cursor.inside");
		this.#wantsWheel = names.some((name) => name.startsWith("cursor.wheel."));
		this.#wantsButtons = BUTTONS.some(({ name }) =>
			names.some((n) => n.startsWith(`cursor.${name}.`)),
		);
		const listen = (type: string, handler: EventListener) => {
			this.#env.target.addEventListener(type, handler, { capture: true, passive: true });
			this.#listening.push([type, handler]);
		};
		if (this.#wantsPosition || this.#wantsInside || this.#wantsButtons) {
			for (const type of ["pointerdown", "pointermove", "pointerup", "pointercancel"]) {
				listen(type, this.#pointer);
			}
			listen("pointerout", this.#out);
			listen("blur", this.#blur);
		}
		if (this.#wantsWheel) listen("wheel", this.#onWheel);
	}

	value = (name: string): number | undefined => this.#readers.get(name)?.();

	advance(frame: number, playing: boolean) {
		// A playing project shows a change on its next frame: drawing this one again (a resize, a new
		// uniform) must not take the next step of the queue before that frame has shown this one.
		if (frame === this.#frame && !(this.#dirty && !playing)) return;
		this.#frame = frame;
		this.#dirty = false;
		const shown = this.#shown;
		const box =
			this.#wantsPosition || this.#wantsInside || this.#wantsWheel
				? this.#boxNow()
				: undefined;
		const at = this.#at;
		if (box && at) {
			shown.x = (at.x - box.left) / box.width;
			shown.y = 1 - (at.y - box.top) / box.height;
		}
		shown.inside = box && at && this.#present && this.#over(box, at) ? 1 : 0;
		const canvas = this.#canvas();
		shown.wheelX = box && canvas ? (this.#wheel.x * canvas.width) / box.width : 0;
		shown.wheelY = box && canvas ? (this.#wheel.y * canvas.height) / box.height : 0;
		this.#wheel = { x: 0, y: 0 };
		let more = shown.wheelX !== 0 || shown.wheelY !== 0;
		for (const [i, queue] of this.#queues.entries()) {
			const change = queue.shift();
			if (change !== undefined) this.#shownDown[i] = change;
			shown.down[i] = this.#shownDown[i] ? 1 : 0;
			shown.pressed[i] = change === true ? 1 : 0;
			shown.released[i] = change === false ? 1 : 0;
			more ||= change !== undefined || queue.length > 0;
		}
		// A paused project draws once more for each change still queued, and once more after the last:
		// the frame it rests on has no press, release or wheel movement left in it.
		if (more && !playing) this.#touch();
	}

	stop() {
		for (const [type, handler] of this.#listening) {
			this.#env.target.removeEventListener(type, handler, { capture: true });
		}
		this.#listening.length = 0;
		for (const queue of this.#queues) queue.length = 0;
	}

	#boxNow(): CursorBox | undefined {
		const canvas = this.#canvas();
		return canvas ? this.#env.box(canvas) : undefined;
	}

	#over(box: CursorBox, at: { x: number; y: number }): boolean {
		return (
			at.x >= box.left &&
			at.x < box.left + box.width &&
			at.y >= box.top &&
			at.y < box.top + box.height
		);
	}

	/** Marks a change the plan reads: the next advance to the same frame takes it. */
	#touch() {
		this.#dirty = true;
		this.#changed();
	}

	#pointer: EventListener = (given) => {
		const event = given as PointerEvent;
		if (!event.isPrimary) return;
		let relevant = false;
		const { x, y } = this.#at ?? { x: Number.NaN, y: Number.NaN };
		this.#at = { x: event.clientX, y: event.clientY };
		const moved = x !== event.clientX || y !== event.clientY;
		const { width, height } = this.#env.size();
		const present =
			event.type === "pointercancel"
				? false
				: event.pointerType === "touch"
					? event.buttons !== 0
					: event.clientX >= 0 &&
						event.clientY >= 0 &&
						event.clientX < width &&
						event.clientY < height;
		if (this.#wantsPosition && moved) relevant = true;
		if (this.#wantsInside && this.#insideChanged(present)) relevant = true;
		this.#present = present;
		if (event.type === "pointercancel") this.#release();
		else if (this.#setButtons(event.buttons)) relevant ||= this.#wantsButtons;
		if (relevant) this.#touch();
	};

	/** Whether the pointer's being over the canvas differs from what the last frame showed. */
	#insideChanged(present: boolean): boolean {
		const inside = present && this.#at !== undefined && this.#overCanvas(this.#at);
		return inside !== (this.#shown.inside === 1);
	}

	#overCanvas(at: { x: number; y: number }): boolean {
		const box = this.#boxNow();
		return box !== undefined && this.#over(box, at);
	}

	#out: EventListener = (given) => {
		const event = given as PointerEvent;
		if (!event.isPrimary || event.relatedTarget !== null || event.buttons !== 0) return;
		if (!this.#present) return;
		this.#present = false;
		if (this.#wantsInside && this.#shown.inside === 1) this.#touch();
	};

	#blur = () => {
		if (this.#release() && this.#wantsButtons) this.#touch();
	};

	#onWheel: EventListener = (given) => {
		const event = given as WheelEvent;
		if (!this.#overCanvas({ x: event.clientX, y: event.clientY })) return;
		const unit =
			event.deltaMode === 1
				? LINE_PIXELS
				: event.deltaMode === 2
					? (this.#boxNow()?.height ?? this.#env.size().height)
					: 1;
		this.#wheel.x += event.deltaX * unit;
		this.#wheel.y -= event.deltaY * unit;
		this.#touch();
	};

	/** Queues the changes that take the buttons from the ones down to `mask`. Whether there were any. */
	#setButtons(buttons: number): boolean {
		const held = buttons & (1 | 2 | 4);
		this.#elsewhere &= held;
		const pressed = held & ~this.#mask & ~this.#elsewhere;
		if (pressed !== 0 && !(this.#at && this.#overCanvas(this.#at))) this.#elsewhere |= pressed;
		const mask = held & ~this.#elsewhere;
		let changed = false;
		for (const [i, { bit }] of BUTTONS.entries()) {
			const was = (this.#mask & bit) !== 0;
			const is = (mask & bit) !== 0;
			if (was === is) continue;
			changed = true;
			const queue = this.#queues[i];
			queue?.push(is);
			if (queue && queue.length > MAX_QUEUED) queue.splice(0, 2);
		}
		this.#mask = mask;
		return changed;
	}

	/** Releases every button that is down. Whether there were any. */
	#release(): boolean {
		return this.#setButtons(0);
	}
}
