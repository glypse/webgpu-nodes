import type { Command } from "$core";

/** A pause in typing this long ends its undo step. */
const TYPING_PAUSE_MS = 1000;

/** Commands that change how the project is looked at, or the history, not its content. */
const NOT_EDITS = new Set<Command["kind"]>([
	"beginGesture",
	"endGesture",
	"undo",
	"redo",
	"loadFromString",
	"markSaved",
	"setViewport",
	"setScreen",
	"setAreaEditor",
	"setAreaPath",
	"setActiveArea",
	"selectNodes",
	"enterGroup",
	"exitGroup",
	"jumpToPath",
]);

/** Commands the model ends an open gesture for. */
const CLOSING = new Set<Command["kind"]>(["undo", "redo", "loadFromString", "markSaved"]);

/**
 * Makes one undo step of the edits of one user action: a press of the pointer
 * (whatever it drags), a stretch of typing, or a `hold`. The model's gesture
 * is begun by the first edit inside such an action, so an action that edits
 * nothing sends nothing.
 */
export class UndoGestures {
	private pressed = false;
	private holds = 0;
	private typing: { target: EventTarget; timer: ReturnType<typeof setTimeout> } | undefined;
	/** The model has a gesture open. */
	private open = false;
	/** The gesture is over, and the model not yet told. */
	private over = false;
	/** Edits now are someone else's, or a field's last word as focus leaves it. */
	private apart = 0;
	private leaving = false;
	/** Ends waiting for the rest of their event's handlers to run. */
	private readonly pending = new Map<() => void, ReturnType<typeof setTimeout>>();

	constructor(private readonly send: (kind: "beginGesture" | "endGesture") => void) {}

	/** Call with each command before it's applied. */
	before(kind: Command["kind"]): void {
		this.end();
		if (CLOSING.has(kind)) this.open = false;
		if (this.open || this.apart > 0 || this.leaving || NOT_EDITS.has(kind)) return;
		if (!this.pressed && this.holds === 0 && !this.typing) return;
		this.send("beginGesture");
		this.open = true;
	}

	/** Runs `edit` as a step of its own; the user's action goes on in a new one. */
	separately<T>(edit: () => T): T {
		this.close();
		this.apart++;
		try {
			return edit();
		} finally {
			this.apart--;
		}
	}

	/** Keeps the edits until the returned function is called in one step. */
	hold(): () => void {
		this.holds++;
		let held = true;
		return () => {
			if (!held) return;
			held = false;
			this.holds--;
			this.settle();
		};
	}

	/** Follows the window's input. Returns what stops following and ends any step. */
	listen(window: Window): () => void {
		const listeners = new AbortController();
		const on = <K extends keyof WindowEventMap>(
			type: K,
			listener: (event: WindowEventMap[K]) => void,
			capture = true,
		) => {
			window.addEventListener(type, listener, { capture, signal: listeners.signal });
		};

		on("pointerdown", (event) => {
			this.leaving = false;
			if (event.button !== 0) return;
			this.flush();
			this.endTyping();
			this.pressed = true;
		});
		on("pointerup", (event) => {
			if (event.button === 0) this.later(this.release);
		});
		on("pointercancel", () => {
			this.later(this.release);
		});
		on("lostpointercapture", () => {
			this.later(this.release);
		});
		// A release the page never heard of, e.g. over a dialog of the browser's.
		on("pointermove", (event) => {
			if (this.pressed && (event.buttons & 1) === 0) this.later(this.release);
		});
		on("keydown", (event) => {
			this.leaving = false;
			if (event.key === "Escape") this.later(this.escape);
		});
		on("input", (event) => {
			const target = event.target;
			if (!target || this.pressed || this.holds > 0 || !isTextEntry(target)) return;
			if (this.typing && this.typing.target !== target) this.endTyping();
			clearTimeout(this.typing?.timer);
			this.typing = {
				target,
				timer: setTimeout(() => {
					this.endTyping();
				}, TYPING_PAUSE_MS),
			};
		});
		// Captured at the window, so it runs before the field's own handler.
		on("blur", (event) => {
			if (event.target === window) {
				this.pressed = false;
				this.endTyping();
				this.close();
				return;
			}
			// Only a field edits as it's left.
			if (!event.target || !isTextEntry(event.target)) return;
			this.endTyping();
			this.close();
			this.leaving = true;
		});
		on(
			"focusout",
			() => {
				this.leaving = false;
			},
			false,
		);

		return () => {
			listeners.abort();
			for (const timer of this.pending.values()) clearTimeout(timer);
			this.pending.clear();
			clearTimeout(this.typing?.timer);
			this.typing = undefined;
			this.pressed = false;
			this.holds = 0;
			this.leaving = false;
			this.close();
		};
	}

	private readonly release = () => {
		this.pressed = false;
		this.settle();
	};

	private readonly escape = () => {
		this.endTyping();
		this.close();
	};

	/** Runs `end` once the event being handled has reached every listener, whose edits it covers. */
	private later(end: () => void) {
		if (this.pending.has(end)) return;
		this.pending.set(
			end,
			setTimeout(() => {
				this.pending.delete(end);
				end();
			}),
		);
	}

	private flush() {
		for (const [end, timer] of this.pending) {
			clearTimeout(timer);
			this.pending.delete(end);
			end();
		}
	}

	private endTyping() {
		if (!this.typing) return;
		clearTimeout(this.typing.timer);
		this.typing = undefined;
		this.settle();
	}

	private settle() {
		if (!this.pressed && this.holds === 0 && !this.typing) this.close();
	}

	/**
	 * Tells the model before the next command, or in a microtask: an action can
	 * end while the page is being updated (a focused element removed), when the
	 * model's state mustn't change.
	 */
	private close() {
		if (!this.open) return;
		this.open = false;
		this.over = true;
		queueMicrotask(() => {
			this.end();
		});
	}

	private end() {
		if (!this.over) return;
		this.over = false;
		this.send("endGesture");
	}
}

function isTextEntry(target: EventTarget): boolean {
	if (target instanceof HTMLTextAreaElement) return true;
	if (target instanceof HTMLInputElement) return !["checkbox", "radio"].includes(target.type);
	return target instanceof HTMLElement && target.isContentEditable;
}
