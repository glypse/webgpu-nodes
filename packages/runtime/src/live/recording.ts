import { encodeRecording, openRecording, type RecordingPlayback } from "$core";
import type { LiveValueSource } from "$player";

/**
 * Collects the live values a plan reads, frame by frame, into a recording (`frame-ir`'s
 * `recording.rs` is the file). A value is kept as the plan read it, raw; a name the plan starts to
 * read late has its default (NaN) before. Reading through `source` makes the plan see what is
 * recorded, which is the value rounded to f32, so playing the recording back draws the same.
 */
export class LiveRecorder {
	private readonly names: string[] = [];
	private readonly columns: Float32Array[] = [];
	private readonly times: number[] = [];
	private capacity = 0;

	/** Frames recorded so far. */
	get frames(): number {
		return this.times.length;
	}

	/** The project time of the last frame recorded, or 0. */
	get seconds(): number {
		return this.times.at(-1) ?? 0;
	}

	/** `source`, with each value rounded as it will be recorded. */
	source(source: LiveValueSource | undefined): LiveValueSource | undefined {
		if (!source) return undefined;
		return (name) => {
			const value = source(name);
			return value === undefined ? undefined : Math.fround(value);
		};
	}

	/**
	 * Records the frame at project `time`: the value of each of `names` in `source`. A time that
	 * isn't after the last one's is a frame drawn again, which adds nothing.
	 */
	record(time: number, names: readonly string[], source: LiveValueSource | undefined) {
		if (!Number.isFinite(time) || time <= (this.times.at(-1) ?? -Infinity)) return;
		const frame = this.times.length;
		if (frame === this.capacity) this.grow();
		this.times.push(time);
		for (const name of names) {
			if (this.names.includes(name)) continue;
			this.names.push(name);
			this.columns.push(new Float32Array(this.capacity).fill(Number.NaN));
		}
		this.names.forEach((name, i) => {
			const column = this.columns[i];
			if (!column) return;
			column[frame] = names.includes(name) ? (source?.(name) ?? Number.NaN) : Number.NaN;
		});
	}

	private grow() {
		this.capacity = Math.max(1024, this.capacity * 2);
		this.columns.forEach((column, i) => {
			const bigger = new Float32Array(this.capacity).fill(Number.NaN);
			bigger.set(column);
			this.columns[i] = bigger;
		});
	}

	/** The recording's file, or `undefined` when no frame was recorded. */
	finish(): Uint8Array | undefined {
		const frames = this.times.length;
		if (frames === 0) return undefined;
		const values = new Float32Array(this.names.length * frames);
		this.columns.forEach((column, i) => {
			values.set(column.subarray(0, frames), i * frames);
		});
		return encodeRecording(this.names, Float64Array.from(this.times), values);
	}
}

/**
 * A recording played in place of the devices: the live values of each frame, by project time.
 * `source` is what a plan reads; `advance` moves it to a frame (the host calls it once for each
 * frame it draws), and `seek` says that the next frame is a jump in time, after which no event
 * is replayed.
 */
export class RecordedInputs {
	private readonly playback: RecordingPlayback;
	private freed = false;
	/** The names recorded. */
	readonly names: readonly string[];
	/** Seconds: the project time of the last frame. */
	readonly duration: number;

	/** Reads a recording's file; throws, saying why, for a damaged one. */
	constructor(bytes: Uint8Array) {
		this.playback = openRecording(bytes);
		this.names = JSON.parse(this.playback.names()) as string[];
		this.duration = this.playback.duration();
	}

	readonly source: LiveValueSource = (name) => {
		if (this.freed) return undefined;
		const value = this.playback.value(name);
		return Number.isNaN(value) ? undefined : value;
	};

	advance(time: number) {
		if (!this.freed) this.playback.advance(time);
	}

	seek() {
		if (!this.freed) this.playback.seek();
	}

	/** Gives the memory back; `source` then gives defaults. */
	free() {
		if (this.freed) return;
		this.freed = true;
		this.playback.free();
	}
}
