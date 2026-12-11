/** Runs callbacks on one animation frame, all with the same timestamp. */
export type FrameCallback = (timestamp: number) => void;

/**
 * Requests and cancels animation frames for callbacks, with one browser frame
 * request for all of them. A callback requested while the callbacks run waits
 * for the next frame.
 */
export class FrameLoop {
	private callbacks = new Map<number, FrameCallback>();
	private nextId = 1;
	private request: number | undefined;

	constructor(
		private readonly raf: (callback: (timestamp: number) => void) => number = (callback) =>
			requestAnimationFrame(callback),
		private readonly cancelRaf: (handle: number) => void = (handle) => {
			cancelAnimationFrame(handle);
		},
	) {}

	add(callback: FrameCallback): number {
		const id = this.nextId++;
		this.callbacks.set(id, callback);
		this.request ??= this.raf(this.tick);
		return id;
	}

	cancel(id: number) {
		if (!this.callbacks.delete(id)) return;
		if (this.callbacks.size > 0 || this.request === undefined) return;
		this.cancelRaf(this.request);
		this.request = undefined;
	}

	private tick = (timestamp: number) => {
		this.request = undefined;
		const due = [...this.callbacks.values()];
		this.callbacks.clear();
		for (const callback of due) callback(timestamp);
	};
}
