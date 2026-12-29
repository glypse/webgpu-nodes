import { type Tracker as PlanTracker, trackingSets } from "../../core";
/**
 * Runs the trackers a plan reads, and gives each person's points to the plan. A host makes one
 * `Tracking`, gives it each plan it shows (`sync`), and calls `advance` for each frame drawn.
 *
 * A tracker is known by its source, models, quality, people and graphics card: a plan edited
 * without changing one keeps it running, with the same people. One no longer listed is closed,
 * and its camera given back; a new one starts. A video or an image isn't tracked yet.
 */
import { cameraOf, type MediaLibrary } from "../../media";
import type { CompiledPlan } from "../../renderer";
import type { CameraNotice } from "../camera";
import type { TrackingResult } from "./messages";
import { People, TRACKING_SETS, type TrackingSet } from "./people";
import { at, type Body, type Face, type Hand, type Landmark, type Picture } from "./points";
import { Tracker, type TrackerOptions, type TrackerState } from "./tracker";

export type { TrackingSet } from "./people";

/** The cameras a tracker reads, as the host's media gives them. */
export type TrackingMedia = Pick<MediaLibrary, "cameras" | "useCameras">;

/** What the host gives a `Tracking`. `base` and `workerUrl` are as `TrackerOptions` takes them. */
export type TrackingOptions = {
	media: TrackingMedia;
	/** Where the tracking folder is served, e.g. `/tracking`. */
	base: string;
	/** Where the worker script is served, e.g. `/tracking/worker.js`. */
	workerUrl: string;
	/**
	 * Called when a result or a state changed, for a paused project to draw again. A result that
	 * answers a picture offered by a frame drawn for an earlier change doesn't ask again, so a
	 * paused project with a running camera settles after one more draw.
	 */
	changed: () => void;
	/**
	 * Called with each person's set of points as it is given to the plan (`values` as `setTracking`
	 * takes them), for a recording to keep. `resend` gives every current set again.
	 */
	listen?: (tracker: string, person: number, set: TrackingSet, values: Float32Array) => void;
	/** The page's clock in milliseconds, which cameras run on (`performance.now` by default). */
	clock?: () => number;
	loadScript?: TrackerOptions["loadScript"];
	createWorker?: TrackerOptions["createWorker"];
};

/** The plan's part that tracking uses: its trackers, and where their values go. */
export type TrackingPlan = Pick<CompiledPlan, "trackers" | "setTracking" | "trackerSmoothing">;

/** One tracker's state, for the host to show. `failed` says why in a sentence. */
export type TrackingStatus = {
	/** The tracker's name in the plan (`track.<id>...`). */
	id: string;
	source: string;
	state: TrackerState;
};

/** The sets of a person the plan reads from a tracker, by name. */
function setsOf(tracker: PlanTracker): TrackingSet[] {
	return tracker.sets.flatMap((set) => TRACKING_SETS.at(set) ?? []);
}

/** A tracker's identity across plans. */
function keyOf(tracker: PlanTracker): string {
	return [
		tracker.source,
		tracker.hands,
		tracker.body,
		tracker.face,
		tracker.quality,
		tracker.people,
		tracker.gpu,
	].join("|");
}

/** `count` points from `start` in `flat`, each `stride` numbers: x, y, z and visibility when `stride` is 4. */
function pointsOf(flat: Float32Array, start: number, count: number, stride: 3 | 4): Landmark[] {
	return Array.from({ length: count }, (_, i) => {
		const o = start + i * stride;
		const point: Landmark = { x: at(flat, o), y: at(flat, o + 1), z: at(flat, o + 2) };
		return stride === 4 ? { ...point, visibility: at(flat, o + 3) } : point;
	});
}

/** A worker's result, as the points of the picture `People` takes. */
export function pictureOf(result: TrackingResult): Picture {
	const hands: Hand[] = [];
	if (result.hands) {
		const { count, landmarks, world, handedness } = result.hands;
		for (let i = 0; i < count; i++) {
			hands.push({
				handedness: at(handedness, i * 2) === 1 ? "Right" : "Left",
				score: at(handedness, i * 2 + 1),
				landmarks: pointsOf(landmarks, i * 21 * 3, 21, 3),
				worldLandmarks: pointsOf(world, i * 21 * 3, 21, 3),
			});
		}
	}
	const bodies: Body[] = [];
	if (result.body) {
		const { count, landmarks, world } = result.body;
		for (let i = 0; i < count; i++) {
			bodies.push({
				landmarks: pointsOf(landmarks, i * 33 * 4, 33, 4),
				worldLandmarks: pointsOf(world, i * 33 * 3, 33, 3),
			});
		}
	}
	const faces: Face[] = [];
	if (result.face) {
		const { count, landmarks, expressions } = result.face;
		for (let i = 0; i < count; i++) {
			faces.push({
				landmarks: pointsOf(landmarks, i * 478 * 3, 478, 3),
				blendshapes: Array.from({ length: 52 }, (_, k) => at(expressions, i * 52 + k)),
			});
		}
	}
	return { hands, bodies, faces };
}

/** One tracker a plan reads, while it runs. */
type Entry = {
	key: string;
	/** Where the plan lists it now. */
	index: number;
	tracker: PlanTracker;
	people: People;
	/** Its camera, when it reads one (only cameras are tracked for now). */
	camera: { device: string; mirror: boolean } | undefined;
	/** The camera's version last offered: one frame per version. */
	version: number;
	/** Whether the picture in flight was offered by a frame drawn for a change, not a new one. */
	quiet: boolean;
	/** Gives the camera back, which the tracker's lease held. */
	release: (() => void) | undefined;
	/** The worker, once a camera is there to track. */
	worker: Tracker | undefined;
	/** Why the tracker can't run, when it can't: a camera's notice, or a failure to start. */
	problem: string | undefined;
	/** The worker's state, once it has one. */
	state: TrackerState;
	closed: boolean;
};

const UNSUPPORTED = "Tracking a video or an image comes later.";

/**
 * The trackers of a plan, each with its worker and camera. Nothing starts until a plan lists a
 * tracker: a plan without one makes no worker and loads nothing.
 */
export class Tracking {
	readonly #options: TrackingOptions;
	#plan: TrackingPlan | undefined;
	#entries = new Map<string, Entry>();
	#order: Entry[] = [];
	#stopped = false;
	/** Whether a result has asked for a draw since the last `advance`. */
	#askedDraw = false;
	/** Whether the frame being drawn was asked for by a result: its offers are quiet. */
	#quiet = false;

	constructor(options: TrackingOptions) {
		this.#options = options;
	}

	#now(): number {
		return this.#options.clock?.() ?? performance.now();
	}

	/** Lists the plan's trackers: those it still lists keep running, others start or stop. */
	sync(plan: CompiledPlan | TrackingPlan | undefined): void {
		if (this.#stopped) return;
		this.#plan = plan;
		const next = new Map<string, Entry>();
		const order: Entry[] = [];
		const trackers = plan?.trackers ?? [];
		trackers.forEach((tracker, index) => {
			// Two identical trackers in one plan are told apart by their order.
			let key = keyOf(tracker);
			for (let n = 1; next.has(key); n++) key = `${keyOf(tracker)}#${String(n)}`;
			let entry = this.#entries.get(key);
			if (entry) {
				entry.index = index;
				// Its name in the plan may be another.
				entry.tracker = tracker;
				this.#entries.delete(key);
			} else {
				entry = this.#start(key, index, tracker);
			}
			next.set(key, entry);
			order.push(entry);
		});
		for (const entry of this.#entries.values()) this.#close(entry);
		this.#entries = next;
		this.#order = order;
		// The values a plan keeps are given to it again at once.
		for (const entry of order) this.#give(entry);
	}

	/**
	 * Offers each camera's newest picture, once per version, at the page's time. Called once for
	 * each frame drawn. Never waits: a picture the worker is busy with is dropped.
	 */
	advance(): void {
		this.#quiet = this.#askedDraw;
		this.#askedDraw = false;
		const now = this.#now();
		for (const entry of this.#order) {
			if (!entry.worker || !entry.camera) continue;
			const picture = this.#options.media.cameras?.picture(entry.camera.device);
			if (!picture || picture.version === entry.version) continue;
			entry.version = picture.version;
			entry.quiet = this.#quiet;
			const frame = new VideoFrame(picture.source, { timestamp: Math.round(now * 1000) });
			entry.worker.offer(frame, now);
		}
	}

	/** Each tracker's state, in the order the plan lists them. */
	get states(): readonly TrackingStatus[] {
		return this.#order.map((entry): TrackingStatus => ({
			id: entry.tracker.id,
			source: entry.tracker.source,
			state:
				entry.problem !== undefined
					? { state: "failed", message: entry.problem }
					: entry.state,
		}));
	}

	/** Closes every worker and gives every camera back. Nothing runs after it. */
	stop(): void {
		if (this.#stopped) return;
		this.#stopped = true;
		for (const entry of this.#entries.values()) this.#close(entry);
		this.#entries = new Map();
		this.#order = [];
		this.#plan = undefined;
	}

	#start(key: string, index: number, tracker: PlanTracker): Entry {
		const entry: Entry = {
			key,
			index,
			tracker,
			people: new People(tracker.people),
			camera: undefined,
			version: 0,
			quiet: false,
			release: undefined,
			worker: undefined,
			problem: undefined,
			state: { state: "loading" },
			closed: false,
		};
		if (tracker.kind !== "camera") {
			entry.problem = UNSUPPORTED;
			return entry;
		}
		const camera = cameraOf(tracker.source);
		if (!camera) {
			entry.problem = `Tracking can't read ${tracker.source}.`;
			return entry;
		}
		entry.camera = camera;
		entry.release = this.#options.media.useCameras(
			[camera.device],
			(notice: CameraNotice | undefined) => {
				entry.problem = notice?.message;
				this.#options.changed();
			},
		);
		try {
			entry.worker = new Tracker(
				{
					base: this.#options.base,
					workerUrl: this.#options.workerUrl,
					hands: tracker.hands,
					body: tracker.body,
					face: tracker.face,
					quality: tracker.quality,
					people: tracker.people,
					gpu: tracker.gpu,
					loadScript: this.#options.loadScript,
					createWorker: this.#options.createWorker,
				},
				(result) => {
					this.#receive(entry, result);
				},
				(state) => {
					entry.state = state;
					this.#options.changed();
				},
			);
		} catch (error) {
			entry.problem = error instanceof Error ? error.message : String(error);
		}
		return entry;
	}

	#receive(entry: Entry, result: TrackingResult): void {
		if (entry.closed) return;
		const plan = this.#plan;
		if (!plan) return;
		const smoothing = plan.trackerSmoothing(entry.index);
		entry.people.update(pictureOf(result), result.time / 1000, {
			mirror: entry.camera?.mirror ?? false,
			smoothing: Number.isFinite(smoothing) ? smoothing : 0,
		});
		this.#give(entry);
		if (entry.quiet) return;
		this.#askedDraw = true;
		this.#options.changed();
	}

	/** Gives the plan each person's points for the sets its models give. */
	#give(entry: Entry): void {
		const plan = this.#plan;
		if (!plan || entry.closed) return;
		for (let person = 0; person < entry.tracker.people; person++) {
			for (const set of setsOf(entry.tracker)) {
				const values = entry.people.points(person, set);
				plan.setTracking(entry.index, person, trackingSets[set], values);
				this.#options.listen?.(entry.tracker.id, person, set, values);
			}
		}
	}

	/** Gives the listener every set of every current tracker again, as a recording starts. */
	resend(): void {
		if (!this.#options.listen) return;
		for (const entry of this.#order) {
			if (entry.closed) continue;
			for (let person = 0; person < entry.tracker.people; person++) {
				for (const set of setsOf(entry.tracker)) {
					this.#options.listen(
						entry.tracker.id,
						person,
						set,
						entry.people.points(person, set),
					);
				}
			}
		}
	}

	#close(entry: Entry): void {
		if (entry.closed) return;
		entry.closed = true;
		entry.worker?.close();
		entry.release?.();
		entry.release = undefined;
	}
}
