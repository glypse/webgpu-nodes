/** How long to wait for a paint that doesn't come, as in a hidden tab. */
const UNPAINTED_MS = 100;

/**
 * Runs the latest task scheduled once the page has painted what was changed
 * before it, so the work it does doesn't hold that paint back.
 */
export class AfterPaint {
	private task: (() => void) | undefined;
	private frame: number | undefined;
	private timer: ReturnType<typeof setTimeout> | undefined;

	/** `task` takes the place of one still waiting. */
	schedule(task: () => void) {
		this.task = task;
		if (this.timer !== undefined) return;
		this.timer = setTimeout(this.flush, UNPAINTED_MS);
		this.frame = requestAnimationFrame(() => {
			// A frame's callbacks run before its paint; a timer set from one, after.
			clearTimeout(this.timer);
			this.timer = setTimeout(this.flush);
		});
	}

	/** Runs the waiting task now, if there is one. */
	readonly flush = () => {
		const task = this.task;
		this.cancel();
		task?.();
	};

	cancel() {
		if (this.frame !== undefined) cancelAnimationFrame(this.frame);
		clearTimeout(this.timer);
		this.frame = undefined;
		this.timer = undefined;
		this.task = undefined;
	}
}
