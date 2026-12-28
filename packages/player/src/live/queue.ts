/**
 * The most changes kept for one button or finger while the project draws nothing (paused, or off
 * screen). Past it the two oldest go: changes alternate between down and up, so what's left still
 * does, and a drawing project sees the latest ones.
 */
export const MAX_QUEUED = 64;

/**
 * The changes of one button or finger that no frame has shown yet, oldest first. A frame shows
 * one at most, so a press and release between two frames show as two frames, and two quick
 * clicks as two presses, in order.
 */
export class ChangeQueue<T> {
	readonly #changes: T[] = [];

	get length(): number {
		return this.#changes.length;
	}

	push(change: T) {
		this.#changes.push(change);
		if (this.#changes.length > MAX_QUEUED) this.#changes.splice(0, 2);
	}

	/** The oldest change, which leaves the queue: `undefined` when there is none. */
	shift(): T | undefined {
		return this.#changes.shift();
	}

	clear() {
		this.#changes.length = 0;
	}
}
