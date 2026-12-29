import { encodeRecording, openRecording, type RecordingPlayback } from "$core";
import { type LiveValueSource, trackingSets } from "$player";
import type { TrackingSet } from "$player/tracking";

/**
 * A track as the recorder keeps it: the values the caller gave last, and each change it made at a
 * frame. Its arrays grow as the columns do.
 */
class RecordedTrack {
	readonly name: string;
	readonly width: number;
	/** The values given last, copied: the next frame recorded takes them. */
	private readonly latest: Float32Array;
	private given = false;
	private changes = 0;
	private frames = new Uint32Array(0);
	private values = new Float32Array(0);

	constructor(name: string, width: number) {
		this.name = name;
		this.width = width;
		this.latest = new Float32Array(width);
	}

	set(values: Float32Array) {
		for (let i = 0; i < this.width; i++) {
			const value = Math.fround(values[i] ?? 0);
			// A value that isn't a number is recorded as 0.
			this.latest[i] = Number.isFinite(value) ? value : 0;
		}
		this.given = true;
	}

	/** Adds a change at `frame` if the values given differ from those of the last change. */
	record(frame: number) {
		if (!this.given || this.isLastChange()) return;
		if (this.changes === this.frames.length) this.grow();
		this.frames[this.changes] = frame;
		this.values.set(this.latest, this.changes * this.width);
		this.changes++;
	}

	private isLastChange(): boolean {
		if (this.changes === 0) return false;
		const at = (this.changes - 1) * this.width;
		for (let i = 0; i < this.width; i++) {
			if (!Object.is(this.values[at + i], this.latest[i])) return false;
		}
		return true;
	}

	private grow() {
		const capacity = Math.max(64, this.frames.length * 2);
		const frames = new Uint32Array(capacity);
		frames.set(this.frames);
		this.frames = frames;
		const values = new Float32Array(capacity * this.width);
		values.set(this.values);
		this.values = values;
	}

	/** The track's file part, or `undefined` when it never changed. */
	finish() {
		if (this.changes === 0) return undefined;
		return {
			name: this.name,
			width: this.width,
			frames: this.frames.slice(0, this.changes),
			values: this.values.slice(0, this.changes * this.width),
		};
	}
}

/**
 * Collects the live values a plan reads, frame by frame, into a recording (`frame-ir`'s
 * `recording.rs` is the file). A value is kept as the plan read it, raw; a name the plan starts to
 * read late has its default (NaN) before. Reading through `source` makes the plan see what is
 * recorded, which is the value rounded to f32, so playing the recording back draws the same.
 */
export class LiveRecorder {
	private readonly names: string[] = [];
	/** The column of each name. */
	private readonly index = new Map<string, number>();
	private readonly columns: Float32Array[] = [];
	private readonly times: number[] = [];
	private readonly tracks = new Map<string, RecordedTrack>();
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
			// A track's points are given by `track`, not read as a live value.
			if (name.startsWith("track.")) continue;
			let i = this.index.get(name);
			if (i === undefined) {
				i = this.names.length;
				this.index.set(name, i);
				this.names.push(name);
				this.columns.push(new Float32Array(this.capacity).fill(Number.NaN));
			}
			const column = this.columns[i];
			// Every other value of the frame is NaN already: the columns start as NaN.
			if (column) column[frame] = source?.(name) ?? Number.NaN;
		}
		for (const track of this.tracks.values()) track.record(frame);
	}

	/**
	 * Gives a track's values for the next frame recorded: `values` is copied, and the caller may
	 * reuse it. A frame whose values are the same as the last change's adds nothing. A track that
	 * is given no value before a frame is recorded isn't in the file; NaN is recorded as 0.
	 */
	track(name: string, values: Float32Array) {
		let track = this.tracks.get(name);
		if (!track) {
			track = new RecordedTrack(name, values.length);
			this.tracks.set(name, track);
		} else if (track.width !== values.length) {
			throw new Error(
				`The track "${name}" has ${String(track.width)} values, not ${String(values.length)}.`,
			);
		}
		track.set(values);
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
		const tracks = [...this.tracks.values()].flatMap((track) => track.finish() ?? []);
		return encodeRecording(this.names, Float64Array.from(this.times), values, tracks);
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
	/** The tracks recorded, in the order of the file, with the channels of each. */
	readonly tracks: readonly { readonly name: string; readonly width: number }[];
	/** The channels of each track, written by `readTracks`. */
	private readonly trackValues: Float32Array[];
	/** The change of each track last given by `readTracks`, or -1. */
	private readonly trackChanges: number[];

	/** Reads a recording's file; throws, saying why, for a damaged one. */
	constructor(bytes: Uint8Array) {
		this.playback = openRecording(bytes);
		this.names = JSON.parse(this.playback.names()) as string[];
		this.duration = this.playback.duration();
		this.tracks = JSON.parse(this.playback.tracks()) as { name: string; width: number }[];
		this.trackValues = this.tracks.map((track) => new Float32Array(track.width));
		this.trackChanges = this.tracks.map(() => -1);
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

	/**
	 * Gives each track whose change differs from the one last given: its name and its channels.
	 * `all` gives every track that has a change in effect, as a new plan needs them all. The array
	 * is the same for each call: copy what is kept. Nothing after `free`.
	 */
	readTracks(give: (name: string, values: Float32Array) => void, all = false) {
		if (this.freed) return;
		this.tracks.forEach((track, i) => {
			const values = this.trackValues[i];
			if (!values) return;
			const last = all ? -1 : (this.trackChanges[i] ?? -1);
			const change = this.playback.track(i, values, last);
			if (change < 0 || change === last) return;
			this.trackChanges[i] = change;
			give(track.name, values);
		});
	}

	/** Gives the memory back; `source` then gives defaults. */
	free() {
		if (this.freed) return;
		this.freed = true;
		this.playback.free();
	}
}

/** Each set's part of a track's name: the key the live names use (`frame_ir`'s `Set::key`). */
const TRACK_KEYS: Record<TrackingSet, string> = {
	body: "body",
	leftHand: "lefthand",
	rightHand: "righthand",
	face: "face",
	expression: "expression",
};

/** The name a tracker's person's set has in a recording: `track.<tracker>.<person>.<set>`. */
export function trackName(tracker: string, person: number, set: TrackingSet): string {
	return `track.${tracker}.${String(person)}.${TRACK_KEYS[set]}`;
}

/** Reads a track's name made by `trackName`, or `undefined` for any other. */
function parseTrackName(
	name: string,
): { tracker: string; person: number; set: TrackingSet } | undefined {
	const [head, tracker, person, key, ...rest] = name.split(".");
	if (head !== "track" || tracker === undefined || person === undefined || key === undefined) {
		return undefined;
	}
	if (rest.length > 0 || !/^\d+$/.test(person)) return undefined;
	const set = (Object.keys(TRACK_KEYS) as TrackingSet[]).find((s) => TRACK_KEYS[s] === key);
	return set === undefined ? undefined : { tracker, person: Number(person), set };
}

/**
 * Gives `plan` the points its trackers have in the recording `inputs`, for each track that has a
 * change in effect (`all` gives every one, as a new plan needs them). A tracker keeps its own
 * points when its id is in the recording; else it takes the recorded tracker at its place among
 * the recorded ids, if there is one (a tracker's id changes with its settings). Nothing is given
 * for a tracker the recording doesn't hold: its points keep their defaults.
 */
export function giveTracks(
	inputs: RecordedInputs,
	plan: {
		readonly trackers: readonly { readonly id: string }[];
		setTracking(tracker: number, person: number, set: number, values: Float32Array): void;
	},
	all: boolean,
): void {
	const recorded = [
		...new Set(inputs.tracks.flatMap((track) => parseTrackName(track.name)?.tracker ?? [])),
	];
	const planIds = new Set(plan.trackers.map((tracker) => tracker.id));
	// The plan's index of each recorded tracker's id.
	const indexOf = new Map<string, number>();
	plan.trackers.forEach((tracker, index) => {
		if (recorded.includes(tracker.id)) indexOf.set(tracker.id, index);
	});
	plan.trackers.forEach((tracker, index) => {
		if (recorded.includes(tracker.id)) return;
		const id = recorded[index];
		if (id !== undefined && !planIds.has(id)) indexOf.set(id, index);
	});
	inputs.readTracks((name, values) => {
		const parsed = parseTrackName(name);
		const index = parsed && indexOf.get(parsed.tracker);
		if (!parsed || index === undefined) return;
		plan.setTracking(index, parsed.person, trackingSets[parsed.set], values);
	}, all);
}
