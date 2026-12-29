/**
 * A video or an image, analysed ahead: each picture of its file goes through one tracker, in
 * order, and the points each person has are kept by time, so any frame can be read in any order.
 * A video's frames are read as the Video shows them (`read`, the last frame starting at or before
 * the seconds); an image is analysed once and read at any time.
 *
 * Pictures are decoded one ahead of the worker: while one is tracked, the next is decoded. Results
 * go through `People` (smoothing 0, unmirrored), and each person's set is kept packed: per point
 * the numbers that vary (x, y, depth, confidence, and the metres for hands and bodies), one seen
 * flag for the frame, and the expressions as they are. A set is stored from the first frame it is
 * seen in, so a set never seen costs nothing. No picture is kept.
 *
 * Smoothing in a read averages the frame's points over the frames around it: a Gaussian in time
 * with sigma = smoothing × 0.1 s, cut at 3 sigma, over the frames where the set was seen in one
 * unbroken run. It is centred on the frame's own time, so it doesn't lag, and it isn't the live
 * filter.
 */
import type { MediaLibrary } from "../../media";
import type { TrackingResult } from "./messages";
import { People, TRACKING_SETS, type TrackingSet } from "./people";
import { pictureOf } from "./picture";
import { at } from "./points";
import { Tracker, type TrackerOptions, type TrackerState } from "./tracker";

/** The media an analysis reads a file from, and asks whether it was replaced. */
export type AnalysisMedia = Pick<MediaLibrary, "frames" | "info" | "file">;

export type AnalysisOptions = {
	media: AnalysisMedia;
	/** The asset whose file is analysed. */
	asset: string;
	/** The models, quality, people and graphics card: as the live trackers take them. */
	tracker: TrackerOptions;
	/** Called when its state changes, and after each picture is recorded: the host decides how often to show it. */
	changed?: () => void;
};

/** The tracker's state, with how far the file is analysed: 0 to 1 by time (1 once done). */
export type AnalysisState = TrackerState & { progress: number };

const CLOSED = "The analysis was closed.";
const REPLACED = "The file was replaced while it was analysed.";

/** How many numbers a set takes in the output: its points times the numbers of a point. */
export function setLength(set: TrackingSet): number {
	const layout = LAYOUTS[set];
	return layout.points * layout.stride;
}

/** The numbers a point takes in the output: `TRACKING_STRIDE` (x, y, depth, confidence, seen, metres x, y, z). */
const POINT_STRIDE = 8;
/** The seen flag's place in a point's output numbers. */
const SEEN = 4;
/** How far a Gaussian's reach is, in sigmas. */
const REACH = 3;
/** The relative slack on the reach, so that rounding of the times can't cut a frame on one side. */
const REACH_TOLERANCE = 1e-9;
/** The sigma of smoothing 1, in seconds; smoothing scales it. */
const SIGMA_AT_ONE = 0.1;

/**
 * A set's layout: how many points it has, which of a point's numbers it keeps (`slots`, in
 * People's order), and which of those are averaged when smoothed (the positions and metres, not
 * the confidence). Expressions are one number each.
 */
type Layout = {
	readonly points: number;
	/** The numbers a point takes in People's points and in the output. */
	readonly stride: number;
	readonly slots: readonly number[];
	readonly averaged: readonly boolean[];
};

const WITH_METRES = {
	slots: [0, 1, 2, 3, 5, 6, 7],
	averaged: [true, true, true, false, true, true, true],
};
const FACE = { slots: [0, 1, 2, 3], averaged: [true, true, true, false] };
const LAYOUTS: Readonly<Record<TrackingSet, Layout>> = {
	body: { points: 33, stride: POINT_STRIDE, ...WITH_METRES },
	leftHand: { points: 21, stride: POINT_STRIDE, ...WITH_METRES },
	rightHand: { points: 21, stride: POINT_STRIDE, ...WITH_METRES },
	face: { points: 478, stride: POINT_STRIDE, ...FACE },
	expression: { points: 52, stride: 1, slots: [0], averaged: [true] },
};

/** What a read last gave into an array: a change is any difference from it. */
type ReadKey = { track: Track | undefined; row: number; smoothing: number; count: number };

/** One person's set, by time: a row per frame, with the frame's seen flag and its numbers. */
class Track {
	readonly #layout: Layout;
	/** The numbers a row keeps: `points * slots.length`. */
	readonly #width: number;
	#times = new Float64Array(0);
	#seen = new Uint8Array(0);
	#values = new Float32Array(0);
	#count = 0;
	#started = false;
	/** The Gaussian's running sums, one per number of a row. */
	readonly #sums: Float64Array;
	/** The numbers of a row that are averaged when smoothed, as indices into the row. */
	readonly #averaged: Int32Array;

	constructor(layout: Layout) {
		this.#layout = layout;
		this.#width = layout.points * layout.slots.length;
		this.#sums = new Float64Array(this.#width);
		const averaged: number[] = [];
		for (let i = 0; i < this.#width; i++) {
			if (at(layout.averaged, i % layout.slots.length)) averaged.push(i);
		}
		this.#averaged = Int32Array.from(averaged);
	}

	get count(): number {
		return this.#count;
	}

	get bytes(): number {
		return this.#times.byteLength + this.#seen.byteLength + this.#values.byteLength;
	}

	/** Keeps the frame at `time` (seconds). Nothing is kept until the set is seen once. */
	append(time: number, seen: boolean, source: Float32Array): void {
		if (!this.#started && !seen) return;
		this.#started = true;
		if (this.#count === this.#times.length) this.#grow();
		const row = this.#count++;
		this.#times[row] = time;
		this.#seen[row] = seen ? 1 : 0;
		const { stride, slots } = this.#layout;
		const base = row * this.#width;
		for (let p = 0; p < this.#layout.points; p++) {
			for (let c = 0; c < slots.length; c++) {
				this.#values[base + p * slots.length + c] = at(source, p * stride + at(slots, c));
			}
		}
	}

	#grow(): void {
		const capacity = Math.max(64, this.#times.length * 2);
		const times = new Float64Array(capacity);
		times.set(this.#times);
		this.#times = times;
		const seen = new Uint8Array(capacity);
		seen.set(this.#seen);
		this.#seen = seen;
		const values = new Float32Array(capacity * this.#width);
		values.set(this.#values);
		this.#values = values;
	}

	/** The last row starting at or before `seconds`, or -1 when none does. */
	rowAt(seconds: number): number {
		if (Number.isNaN(seconds) || this.#count === 0 || at(this.#times, 0) > seconds) return -1;
		let low = 0;
		let high = this.#count - 1;
		while (low < high) {
			const mid = (low + high + 1) >> 1;
			if (at(this.#times, mid) <= seconds) low = mid;
			else high = mid - 1;
		}
		return low;
	}

	/**
	 * Writes row `row` into `out`, smoothed by `smoothing` (0 to 1) over the frames of its seen run.
	 * A row not seen, or no row, is written as it is (none: nothing, `out` stays zero).
	 */
	emit(row: number, smoothing: number, out: Float32Array): void {
		if (row < 0) return;
		const { stride, slots, averaged, points } = this.#layout;
		const width = this.#width;
		const base = row * width;
		const seen = at(this.#seen, row) !== 0;
		const smooth = smoothing > 0 && seen;
		if (smooth) {
			const sigma = smoothing * SIGMA_AT_ONE;
			// A frame exactly at the reach is in it on both sides: rounding must not cut one side only.
			const reach = REACH * sigma * (1 + REACH_TOLERANCE);
			const centre = at(this.#times, row);
			let first = row;
			while (
				first > 0 &&
				at(this.#seen, first - 1) !== 0 &&
				centre - at(this.#times, first - 1) <= reach
			) {
				first--;
			}
			let last = row;
			while (
				last + 1 < this.#count &&
				at(this.#seen, last + 1) !== 0 &&
				at(this.#times, last + 1) - centre <= reach
			) {
				last++;
			}
			this.#sums.fill(0);
			let weights = 0;
			for (let r = first; r <= last; r++) {
				const d = (at(this.#times, r) - centre) / sigma;
				const weight = Math.exp(-0.5 * d * d);
				weights += weight;
				const from = r * width;
				const averaged = this.#averaged;
				for (let k = 0; k < averaged.length; k++) {
					const i = at(averaged, k);
					this.#sums[i] = at(this.#sums, i) + weight * at(this.#values, from + i);
				}
			}
			for (let p = 0; p < points; p++) {
				for (let c = 0; c < slots.length; c++) {
					const i = p * slots.length + c;
					const value = at(averaged, c)
						? at(this.#sums, i) / weights
						: at(this.#values, base + i);
					out[p * stride + at(slots, c)] = value;
				}
			}
		} else {
			for (let p = 0; p < points; p++) {
				for (let c = 0; c < slots.length; c++) {
					out[p * stride + at(slots, c)] = at(this.#values, base + p * slots.length + c);
				}
			}
		}
		if (stride === POINT_STRIDE) {
			for (let p = 0; p < points; p++) out[p * stride + SEEN] = seen ? 1 : 0;
		}
	}
}

/** A decoded picture waiting for its result, which is recorded in order. */
type Pending = { job: Promise<TrackingResult>; start: number; end: number };

/** The points of every person and set of a file, analysed ahead. */
export class Analysis {
	readonly #media: AnalysisMedia;
	readonly #asset: string;
	readonly #tracker: Tracker;
	readonly #people: People;
	/** Per person, per set: made when the set is first seen. */
	readonly #tracks: (Track | undefined)[][];
	readonly #controller = new AbortController();
	readonly #keys = new WeakMap<Float32Array, ReadKey>();
	#progress = 0;
	/** The end, in seconds, of the last picture recorded: a frame past it isn't analysed yet. */
	#covered = Number.NEGATIVE_INFINITY;
	#finished = false;
	readonly #changed: (() => void) | undefined;
	#trackerState: TrackerState = { state: "loading" };
	#error: string | undefined;
	#closed = false;
	#resolve: () => void = () => undefined;
	#reject: (error: Error) => void = () => undefined;
	/** Resolves once every picture is recorded; rejects when analysis fails or is closed first. */
	readonly done: Promise<void>;

	/** Starts the analysis at once. A tracker with no model to run throws here. */
	constructor(options: AnalysisOptions) {
		this.#media = options.media;
		this.#asset = options.asset;
		this.#changed = options.changed;
		this.#tracker = new Tracker(
			options.tracker,
			() => undefined,
			(state) => {
				this.#trackerState = state;
				this.#changed?.();
			},
		);
		this.#people = new People(options.tracker.people);
		this.#tracks = Array.from({ length: options.tracker.people }, () =>
			TRACKING_SETS.map((): Track | undefined => undefined),
		);
		this.done = new Promise<void>((resolve, reject) => {
			this.#resolve = resolve;
			this.#reject = reject;
		});
		// Nobody has to wait for `done`: a failure is also in `state`.
		this.done.catch(() => undefined);
		void this.#run();
	}

	/** How far the file is analysed, 0 to 1 by time; 1 once every picture is recorded. */
	get progress(): number {
		return this.#progress;
	}

	/** Whether every picture is recorded: a read then answers any time of the file. */
	get finished(): boolean {
		return this.#finished;
	}

	get state(): AnalysisState {
		if (this.#error !== undefined) {
			return { state: "failed", message: this.#error, progress: this.#progress };
		}
		return { ...this.#trackerState, progress: this.#progress };
	}

	/** The bytes kept for the analysis so far, typed arrays at their capacity. */
	get bytes(): number {
		let total = 0;
		for (const person of this.#tracks) {
			for (const track of person) total += track?.bytes ?? 0;
		}
		return total;
	}

	/** Stops the analysis: the decoder and the worker are closed, and `done` rejects if it hasn't finished. */
	close(): void {
		if (this.#closed) return;
		this.#closed = true;
		this.#controller.abort();
		this.#tracker.close();
		this.#reject(new Error(CLOSED));
	}

	/**
	 * Writes person `person`'s points of `set` at `seconds` into `out`, laid out as `People.points`
	 * lays them out (`TRACKING_STRIDE` numbers a point; one an expression). The frame shown is the last
	 * one starting at or before `seconds`, and it is smoothed by `smoothing` (0 to 1). Before the first
	 * frame, `out` is zero. Returns whether `out` was written: false means it already holds these values
	 * (the last read into it was the same), so nothing is written. Reads allocate nothing.
	 */
	read(
		seconds: number,
		person: number,
		set: TrackingSet,
		smoothing: number,
		out: Float32Array,
	): boolean {
		const length = setLength(set);
		if (out.length !== length) {
			throw new RangeError(
				`a ${set} takes ${String(length)} numbers, not ${String(out.length)}`,
			);
		}
		const track = this.#trackOf(person, set);
		const sm = smoothing > 0 ? Math.min(smoothing, 1) : 0;
		// While the file is analysed, a frame not analysed yet isn't seen, rather than the last one.
		const analysed = this.#finished || seconds < this.#covered;
		const row = analysed ? (track?.rowAt(seconds) ?? -1) : -1;
		const count = sm > 0 ? (track?.count ?? 0) : 0;
		let key = this.#keys.get(out);
		if (key === undefined) {
			key = { track: undefined, row: -2, smoothing: -1, count: -1 };
			this.#keys.set(out, key);
		}
		if (key.track === track && key.row === row && key.smoothing === sm && key.count === count) {
			return false;
		}
		key.track = track;
		key.row = row;
		key.smoothing = sm;
		key.count = count;
		out.fill(0);
		track?.emit(row, sm, out);
		return true;
	}

	#trackOf(person: number, set: TrackingSet): Track | undefined {
		const tracks = this.#tracks[person];
		if (tracks === undefined) throw new RangeError(`no person ${String(person)}`);
		return tracks[TRACKING_SETS.indexOf(set)];
	}

	/** Records person `person`'s set `set` at `time`: nothing is kept for a set not seen yet. */
	#append(person: number, set: TrackingSet, time: number): void {
		const values = this.#people.points(person, set);
		// An expression is seen with its face: the set has no seen flag of its own.
		const seen =
			set === "expression"
				? at(this.#people.points(person, "face"), SEEN) !== 0
				: at(values, SEEN) !== 0;
		const tracks = this.#tracks[person];
		const index = TRACKING_SETS.indexOf(set);
		if (tracks === undefined) return;
		let track = tracks[index];
		if (track === undefined) {
			if (!seen) return;
			track = new Track(LAYOUTS[set]);
			tracks[index] = track;
		}
		track.append(time, seen, values);
	}

	#offer(frame: VideoFrame, start: number, end: number): Pending {
		const job = this.#tracker.process(frame, start * 1000);
		job.catch(() => undefined);
		return { job, start, end };
	}

	/** Waits for a picture's result, and records it. */
	async #record(pending: Pending): Promise<void> {
		const result = await pending.job;
		this.#people.update(pictureOf(result), pending.start, { mirror: false, smoothing: 0 });
		for (let person = 0; person < this.#tracks.length; person++) {
			for (const set of TRACKING_SETS) this.#append(person, set, pending.start);
		}
		const duration = this.#media.info(this.#asset)?.duration ?? 0;
		if (duration > 0 && Number.isFinite(pending.end)) {
			this.#progress = Math.min(1, pending.end / duration);
		}
		this.#covered = pending.end;
		this.#changed?.();
	}

	async #run(): Promise<void> {
		const blob = this.#media.file(this.#asset);
		const pictures = this.#media.frames(this.#asset, this.#controller.signal);
		let previous: Pending | undefined;
		try {
			for (;;) {
				const next = await pictures.next();
				if (next.done) break;
				const { frame, start, end } = next.value;
				if (this.#closed) {
					frame.close();
					break;
				}
				if (this.#media.file(this.#asset) !== blob) {
					frame.close();
					throw new Error(REPLACED);
				}
				const pending = this.#offer(frame, start, end);
				if (previous) await this.#record(previous);
				previous = pending;
			}
			if (previous && !this.#closed) await this.#record(previous);
			if (this.#closed) return;
			this.#progress = 1;
			this.#finished = true;
			this.#resolve();
		} catch (error) {
			if (this.#closed) return;
			const message = error instanceof Error ? error.message : String(error);
			this.#error = message;
			this.#reject(new Error(message));
		} finally {
			await pictures.return();
			this.#tracker.close();
		}
	}
}
