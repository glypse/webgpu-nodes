import type { FrameInputs, PlayerClock, Timing } from "./core";
import { FrameLoop } from "./frame-loop";
import type { FrameMeter } from "./frame-meter";

/**
 * Plays a project clock on animation frames, calling `onFrame` whenever there
 * is a frame to draw: on each new frame while playing, and once after a seek or
 * an `invalidate` (e.g. a new program) while paused. `onFrame` may return a
 * promise of the frame being finished, and frames wait for it. The clock keeps
 * time while `shown` is false; nothing is drawn then.
 */
export class Player {
	/**
	 * Frames drawn but not finished yet before the next waits. A deeper queue
	 * lets a program too heavy for the display's rate pile up work, which the
	 * page's own compositing then waits behind, so the whole UI lags, not
	 * just the preview.
	 */
	maxFramesInFlight = 1;
	private playingState = false;
	private request: number | undefined;
	private lastTimestamp: number | undefined;
	private dirty = true;
	private framesInFlight = 0;
	private current: Timing;
	private shownState = true;

	constructor(
		readonly clock: PlayerClock,
		timing: Timing,
		private onFrame: (frame: FrameInputs) => Promise<unknown> | undefined,
		private frames: FrameLoop = new FrameLoop(),
		/** Measures the rate frames are drawn at while playing; reset on play and pause. */
		readonly meter?: FrameMeter,
	) {
		this.current = timing;
		clock.setTiming(timing.fps, timing.realtime);
		this.schedule();
	}

	get playing(): boolean {
		return this.playingState;
	}

	/** Whether frames are drawn at all; a hidden player keeps its clock but draws nothing. */
	get shown(): boolean {
		return this.shownState;
	}

	set shown(shown: boolean) {
		if (this.shownState === shown) return;
		this.shownState = shown;
		if (shown) this.invalidate();
	}

	/** The project time, delta and frame now. */
	get now(): FrameInputs {
		return this.clock.read();
	}

	play() {
		if (this.playingState) return;
		this.playingState = true;
		this.lastTimestamp = undefined;
		this.meter?.reset();
		this.schedule();
	}

	pause() {
		this.playingState = false;
		this.meter?.reset();
	}

	toggle() {
		if (this.playingState) this.pause();
		else this.play();
	}

	seek(time: number) {
		this.clock.seek(time);
		this.invalidate();
	}

	step(frames: number) {
		this.pause();
		this.clock.step(frames);
		this.invalidate();
	}

	/**
	 * Play at `timing`, re-snapping time to its frame grid when it changes: in
	 * real time, frames count the display's refreshes, so a re-snap may move
	 * the frame (and restart simulations, for which it went back).
	 */
	setTiming(timing: Timing) {
		const current = this.current;
		if (current.fps === timing.fps && current.realtime === timing.realtime) return;
		this.current = timing;
		this.clock.setTiming(timing.fps, timing.realtime);
		this.invalidate();
	}

	/** Draw the current frame again on the next animation frame. */
	invalidate() {
		this.dirty = true;
		this.schedule();
	}

	/** Draw the current frame right away rather than on the next animation frame. */
	drawNow() {
		this.draw();
	}

	destroy() {
		this.playingState = false;
		if (this.request !== undefined) this.frames.cancel(this.request);
		this.request = undefined;
	}

	private schedule() {
		this.request ??= this.frames.add(this.loop);
	}

	private loop = (timestamp: number) => {
		this.request = undefined;
		if (this.playingState) {
			const elapsed =
				this.lastTimestamp === undefined ? 0 : (timestamp - this.lastTimestamp) / 1000;
			this.lastTimestamp = timestamp;
			if (this.clock.tick(elapsed)) this.dirty = true;
			this.schedule();
		}
		if (this.shownState && this.dirty && this.framesInFlight < this.maxFramesInFlight) {
			if (this.playingState) this.meter?.record(timestamp);
			this.draw();
		}
	};

	private draw() {
		this.dirty = false;
		const finished = this.onFrame(this.clock.read());
		if (!finished) return;
		this.clock.drawn();
		this.framesInFlight += 1;
		const release = () => {
			this.framesInFlight -= 1;
			if (this.dirty) this.schedule();
		};
		finished.then(release, release);
	}
}
