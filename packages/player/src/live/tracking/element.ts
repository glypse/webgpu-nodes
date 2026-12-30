/**
 * The tracking of an exported element: its plan's trackers, run by a `Tracking` the element makes
 * when the plan lists one (the element imports this module only then). A camera tracker runs while
 * the element plays and is on screen (`sync`'s `cameras`); a file's points are the export's points
 * file, loaded by its tracker's id, and don't depend on the media's Blob. A problem is reported
 * once: the first tracker that can't run, by its fault (`camera` problems are the camera's own).
 */
import type { FrameInputs } from "../../core";
import { Tracking, type TrackingMedia, type TrackingOptions, type TrackingPlan } from "./manager";
import type { TrackingUrls } from "./messages";
import { type FilePoints, loadPoints } from "./point-tracks";
import type { TrackingFault } from "./tracker";

/** What the element uses of a `Tracking`. */
export type TrackingLike = Pick<Tracking, "sync" | "advance" | "beforeFrame" | "states" | "stop">;

/** A tracking problem the element reports: its fault, and the sentence that says why. */
export type ElementTrackingProblem = { problem: TrackingFault; message: string };

export type ElementTrackingOptions = {
	plan: TrackingPlan;
	media: TrackingMedia;
	/** The tracking files' addresses: none for an export with no camera tracker. */
	urls: TrackingUrls | undefined;
	/** Each file tracker's points file, by the tracker's id in the plan. */
	pointUrls: Readonly<Record<string, string>>;
	/** Called when a result, a state or a file's progress changed, for the element to draw again. */
	changed: () => void;
	/** Called when the first problem changes: a new one, or `undefined` once none is left. */
	problem: (problem: ElementTrackingProblem | undefined) => void;
	/** Makes the tracking. Defaults to a `Tracking`; a test gives its own. */
	make?: (options: TrackingOptions) => TrackingLike;
	/** Loads a points file. Defaults to `loadPoints`; a test gives its own. */
	load?: (url: string) => FilePoints;
};

/**
 * Without a tracking folder, a camera tracker's models have no address and the tracker says so.
 * A file's points never use the addresses.
 */
const NO_URLS: TrackingUrls = { worker: "", loader: "", binary: "" };

export class ElementTracking {
	readonly #plan: TrackingPlan;
	readonly #media: TrackingMedia;
	readonly #tracking: TrackingLike;
	readonly #changed: ElementTrackingOptions["changed"];
	readonly #problem: ElementTrackingOptions["problem"];
	/** The problem last reported, as a key: a change of fault or sentence is a new problem. */
	#reported: string | undefined;
	#stopped = false;

	constructor(options: ElementTrackingOptions) {
		this.#plan = options.plan;
		this.#media = options.media;
		this.#changed = options.changed;
		this.#problem = options.problem;
		const make = options.make ?? ((tracking: TrackingOptions) => new Tracking(tracking));
		const load = options.load ?? loadPoints;
		this.#tracking = make({
			media: options.media,
			urls: options.urls ?? NO_URLS,
			// The points come from the export's file, which doesn't change with the media's Blob.
			pointsOfBlob: false,
			points: ({ id, asset }) => {
				const url = options.pointUrls[id];
				if (url === undefined) throw new Error(`The export has no points file for ${id}.`);
				const points = load(url);
				points.done.then(
					() => {
						this.#learn(asset, points);
					},
					() => undefined,
				);
				return points;
			},
			changed: () => {
				this.#report();
				options.changed();
			},
		});
	}

	/**
	 * Gives the media the size and duration its points file carries, once the file is loaded, when
	 * the media has none of its own: the element doesn't have the picture, so nothing else can. A
	 * frame drawn after this reads the duration a video's seconds need.
	 */
	#learn(asset: string, points: FilePoints): void {
		if (this.#stopped || points.media === undefined) return;
		if (this.#media.info(asset) !== undefined) return;
		this.#media.report(asset, this.#media.file(asset), points.media);
		this.#changed();
	}

	/**
	 * Runs the plan's file trackers and, with `cameras`, its camera trackers. The element passes
	 * `cameras` while it plays and is on screen; without it, the camera workers end and the cameras
	 * are given back.
	 */
	sync(cameras: boolean): void {
		if (this.#stopped) return;
		this.#tracking.sync(this.#plan, { cameras });
		this.#report();
	}

	/** Gives the points for a frame about to be drawn: the cameras' newest picture, then each file's points. */
	draw(frame: FrameInputs): void {
		if (this.#stopped) return;
		this.#tracking.advance();
		this.#tracking.beforeFrame(this.#plan, frame);
	}

	/** Ends every worker and gives every camera back. Nothing is reported after this. */
	stop(): void {
		if (this.#stopped) return;
		this.#stopped = true;
		this.#tracking.stop();
	}

	#report(): void {
		if (this.#stopped) return;
		let next: ElementTrackingProblem | undefined;
		for (const status of this.#tracking.states) {
			const { state } = status;
			if (state.state !== "failed" || state.fault === "camera") continue;
			next = { problem: state.fault, message: state.message };
			break;
		}
		const key = next && `${next.problem}\n${next.message}`;
		if (key === this.#reported) return;
		this.#reported = key;
		this.#problem(next);
	}
}
