/**
 * A video or an image, analysed ahead: each picture of its file goes through one tracker, in
 * order, and the points each person has are kept by time (`PointTracks`), so any frame can be read
 * in any order. A video's frames are read as the Video shows them (`read`, the last frame starting
 * at or before the seconds); an image is analysed once and read at any time.
 *
 * Pictures are decoded one ahead of the worker: while one is tracked, the next is decoded. Results
 * go through `People` (smoothing 0, unmirrored) and are recorded in order. No picture is kept.
 */
import type { MediaInfo } from "../../core";
import type { MediaLibrary } from "../../media";
import type { TrackingResult } from "./messages";
import { People, type TrackingSet } from "./people";
import { pictureOf } from "./picture";
import { type FilePoints, type FileState, PointTracks } from "./point-tracks";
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

const CLOSED = "The analysis was closed.";
const REPLACED = "The file was replaced while it was analysed.";

/** A decoded picture waiting for its result, which is recorded in order. */
type Pending = { job: Promise<TrackingResult>; start: number; end: number };

/** The points of every person and set of a file, analysed ahead. */
export class Analysis implements FilePoints {
	readonly #media: AnalysisMedia;
	readonly #asset: string;
	readonly #tracker: Tracker;
	readonly #people: People;
	readonly #points: PointTracks;
	readonly #controller = new AbortController();
	#progress = 0;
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
		this.#points = new PointTracks(options.tracker.people, {
			hands: options.tracker.hands,
			body: options.tracker.body,
			face: options.tracker.face,
			quality: options.tracker.quality,
		});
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
		return this.#points.complete;
	}

	get state(): FileState {
		if (this.#error !== undefined) {
			const fault =
				this.#trackerState.state === "failed" ? this.#trackerState.fault : "other";
			return { state: "failed", message: this.#error, progress: this.#progress, fault };
		}
		return { ...this.#trackerState, progress: this.#progress };
	}

	/** The bytes kept for the analysis so far, typed arrays at their capacity. */
	get bytes(): number {
		return this.#points.bytes;
	}

	/** The points themselves: an export encodes them as a file (`PointTracks.encode`). */
	get points(): PointTracks {
		return this.#points;
	}

	/** The picture's size and duration, once every picture is recorded. */
	get media(): MediaInfo | undefined {
		return this.#points.media;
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
	 * Writes person `person`'s points of `set` at `seconds` into `out` (see `PointTracks.read`): the
	 * frame shown is the last one starting at or before `seconds`, smoothed by `smoothing` (0 to 1).
	 */
	read(
		seconds: number,
		person: number,
		set: TrackingSet,
		smoothing: number,
		out: Float32Array,
	): boolean {
		return this.#points.read(seconds, person, set, smoothing, out);
	}

	/** Waits for a picture's result, and records it. */
	async #record(pending: Pending): Promise<void> {
		const result = await pending.job;
		this.#people.update(pictureOf(result), pending.start, { mirror: false, smoothing: 0 });
		this.#points.record(pending.start, this.#people);
		const duration = this.#media.info(this.#asset)?.duration ?? 0;
		if (duration > 0 && Number.isFinite(pending.end)) {
			this.#progress = Math.min(1, pending.end / duration);
		}
		this.#points.cover(pending.end);
		this.#changed?.();
	}

	#offer(frame: VideoFrame, start: number, end: number): Pending {
		const job = this.#tracker.process(frame, start * 1000);
		job.catch(() => undefined);
		return { job, start, end };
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
			// Every picture was decoded, so the file has reported its size and duration.
			const info = this.#media.info(this.#asset);
			if (!info) throw new Error("The file's size and duration aren't known.");
			this.#points.setMedia(info);
			this.#progress = 1;
			this.#points.finish();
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
