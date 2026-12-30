import { type FrameInputs, type Tracker as PlanTracker, trackingSets } from "../../core";
/**
 * Runs the trackers a plan reads, and gives each person's points to the plan. A host makes one
 * `Tracking`, gives it each plan it shows (`sync`), calls `beforeFrame` for the plan it draws
 * (file trackers) and `advance` for each frame drawn (cameras).
 *
 * A camera tracker is known by its source, models, quality, people and graphics card: a plan
 * edited without changing one keeps it running, with the same people. One no longer listed is
 * closed, and its camera given back; a new one starts. A video or an image has its points ready
 * ahead (`FilePoints`, from the host): one per file, models, quality, people and graphics card,
 * shared by the trackers that name it. It is kept while a plan lists it, and the last few unlisted
 * ones that finished are kept too, so an undo costs nothing.
 */
import { cameraOf, type MediaLibrary } from "../../media";
import type { CompiledPlan } from "../../renderer";
import type { CameraNotice } from "../camera";
import type { TrackingResult, TrackingUrls } from "./messages";
import { People, TRACKING_SETS, type TrackingSet } from "./people";
import { pictureOf } from "./picture";
import { type FilePoints, type FileState, type PointTracks, setLength } from "./point-tracks";
import { Tracker, type TrackerOptions, type TrackerState, type TrackingFault } from "./tracker";

export type { TrackingSet } from "./people";
export { isTrackingSet, TRACKING_SETS } from "./people";
export type { PointTracks } from "./point-tracks";

/** A tracker that can't run: a camera it can't open (`camera`, which the host reports apart), or tracking's fault. */
export type TrackingProblem = {
	state: "failed";
	message: string;
	fault: TrackingFault | "camera";
};

/** The media a tracker reads: its cameras, and the files a video or an image is analysed from. */
export type TrackingMedia = Pick<
	MediaLibrary,
	"cameras" | "useCameras" | "frames" | "info" | "file" | "report"
>;

/** A video or an image a plan's file tracker reads: the file, the models to run on it, and when its state changes. */
export type FileOptions = {
	/** The tracker's id in the plan (`TrackingUrls`' points of an export are named by it). */
	id: string;
	/** The asset whose file is tracked. */
	asset: string;
	/** The models, quality, people and graphics card: as the live trackers take them. */
	tracker: TrackerOptions;
	/** Called as the points' state or progress changes. */
	changed: () => void;
};

/** What the host gives a `Tracking`. `urls` is as `TrackerOptions` takes it. */
export type TrackingOptions = {
	media: TrackingMedia;
	/**
	 * The points of a file tracker: an `Analysis` of the file as the editor makes it, or a file an
	 * export loaded (`loadPoints`). The manager reads them and never makes an analysis itself.
	 */
	points: (file: FileOptions) => FilePoints;
	/** The address of each tracking file, e.g. `trackingUrls("/tracking")`. */
	urls: TrackingUrls;
	/**
	 * Whether a file's points depend on its media's Blob, which is true by default: the editor's
	 * analysis reads the Blob, so a replaced one is analysed again. An export's points come from a
	 * points file, which doesn't, so it gives `false`: a Blob that arrives after the start doesn't
	 * load them again.
	 */
	pointsOfBlob?: boolean;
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
export type TrackingPlan = Pick<
	CompiledPlan,
	"trackers" | "setTracking" | "trackerSmoothing" | "trackerSeconds"
>;

/**
 * One tracker's state, for the host to show. `failed` says why in a sentence. A file's analysis
 * also says how far it is (`progress`, 0 to 1).
 */
export type TrackingStatus = {
	/** The tracker's name in the plan (`track.<id>...`). */
	id: string;
	source: string;
	state: TrackerState | FileState | TrackingProblem;
};

/** What a plan's `sync` is told besides the plan. `cameras: false` runs the files alone. */
export type SyncOptions = { cameras?: boolean };

/** The sets of a person the plan reads from a tracker, by name. */
function setsOf(tracker: PlanTracker): TrackingSet[] {
	return tracker.sets.flatMap((set) => TRACKING_SETS.at(set) ?? []);
}

/** Whether a tracker with these models gives a set's points. */
function modelGives(models: TrackerOptions, set: TrackingSet): boolean {
	switch (set) {
		case "body":
			return models.body;
		case "leftHand":
		case "rightHand":
			return models.hands;
		case "face":
		case "expression":
			return models.face;
	}
}

/** The part of a tracker that names its points: the picture and the models that analyse it. */
type FileKey = Pick<
	PlanTracker,
	"source" | "hands" | "body" | "face" | "quality" | "people" | "gpu"
>;

/** A tracker's identity across plans. */
function keyOf(tracker: FileKey): string {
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
	problem: Omit<TrackingProblem, "state"> | undefined;
	/** The worker's state, once it has one. */
	state: TrackerState;
	closed: boolean;
};

/** Analyses kept after no plan lists them: at most this many, and this many bytes together. */
const KEPT_COUNT = 4;
const KEPT_BYTES = 64 * 1024 * 1024;
/** The least time between two `changed` calls for an analysis's progress. */
const PROGRESS_INTERVAL_MS = 100;

/** A file's analysis, with what it was made for: the file it analyses and the models it runs. */
type Analyzing = {
	key: string;
	asset: string;
	/** The file the analysis reads: a replaced file is another Blob. */
	blob: Blob | undefined;
	models: TrackerOptions;
	analysis: FilePoints;
};

/** One file tracker a plan lists: its analysis, or why there is none. */
type FileTrack = {
	/** Its place in the plan. */
	index: number;
	tracker: PlanTracker;
	/** The file it was listed with, which `beforeFrame` checks against the media's. */
	blob: Blob | undefined;
	analyzing: Analyzing | undefined;
	problem: Omit<TrackingProblem, "state"> | undefined;
};

/** The values one plan was given for a file's set: the array given, and the analysis it was read from. */
type GivenSet = { out: Float32Array; analysis: FilePoints | undefined };

/** What a plan was given for its file trackers: those of its trackers list, which a new one replaces. */
type Given = { trackers: readonly PlanTracker[]; sets: Map<string, GivenSet> };

/**
 * The trackers of a plan, each with its worker and camera, or with its file's analysis. Nothing
 * starts until a plan lists a tracker: a plan without one makes no worker and loads nothing.
 */
export class Tracking {
	readonly #options: TrackingOptions;
	readonly #media: TrackingMedia;
	#plan: TrackingPlan | undefined;
	#entries = new Map<string, Entry>();
	#order: Entry[] = [];
	/** The file trackers the plan lists, in its order. */
	#files: FileTrack[] = [];
	/** The analyses the plan lists, by key. */
	#listed = new Map<string, Analyzing>();
	/** The finished analyses no plan lists, the most recent last. */
	#kept: Analyzing[] = [];
	/** What each plan was given for its files, by file, person and set (`beforeFrame`). */
	#given = new WeakMap<TrackingPlan, Given>();
	/** Whether the plan's cameras run: `sync`'s option, kept for a re-listing. */
	#cameras = true;
	/** The number each file's Blob was given, for the keys of its analysis. */
	#blobIds = new WeakMap<Blob, number>();
	#blobCount = 0;
	#lastChanged = Number.NEGATIVE_INFINITY;
	#stopped = false;
	/** Whether a result has asked for a draw since the last `advance`. */
	#askedDraw = false;
	/** Whether the frame being drawn was asked for by a result: its offers are quiet. */
	#quiet = false;

	constructor(options: TrackingOptions) {
		this.#options = options;
		this.#media = options.media;
	}

	#now(): number {
		return this.#options.clock?.() ?? performance.now();
	}

	/**
	 * Lists the plan's trackers: those it still lists keep running, others start or stop. With
	 * `cameras: false` the camera trackers aren't started (a recording plays), and the files still are.
	 */
	sync(
		plan: CompiledPlan | TrackingPlan | undefined,
		{ cameras = true }: SyncOptions = {},
	): void {
		if (this.#stopped) return;
		this.#plan = plan;
		this.#cameras = cameras;
		const next = new Map<string, Entry>();
		const order: Entry[] = [];
		const files: FileTrack[] = [];
		const listed = new Map<string, Analyzing>();
		const trackers = plan?.trackers ?? [];
		trackers.forEach((tracker, index) => {
			if (tracker.kind !== "camera") {
				files.push(this.#fileTrack(index, tracker, listed));
				return;
			}
			if (!cameras) return;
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
		this.#files = files;
		this.#retain(listed);
		// The values a plan keeps are given to it again at once.
		for (const entry of order) this.#give(entry);
	}

	/**
	 * The points of the file the plan lists for `tracker`'s picture and models, analysed or loaded:
	 * `undefined` when no listed file has them yet (await `ready` first). An export writes them.
	 */
	pointsOf(tracker: FileKey): PointTracks | undefined {
		const key = keyOf(tracker);
		return this.#files.find((file) => keyOf(file.tracker) === key)?.analyzing?.analysis.points;
	}

	/** The file tracker of `tracker` at `index`, with its analysis taken from `listed`'s kept ones. */
	#fileTrack(index: number, tracker: PlanTracker, listed: Map<string, Analyzing>): FileTrack {
		const blob = this.#blobOf(tracker.source);
		const key = `${keyOf(tracker)}@${String(this.#blobId(blob))}`;
		const file: FileTrack = { index, tracker, blob, analyzing: undefined, problem: undefined };
		const found = listed.get(key) ?? this.#takeAnalysis(key);
		if (found) {
			listed.set(key, found);
			file.analyzing = found;
			return file;
		}
		const models = this.#setup(tracker);
		try {
			const analysis = this.#options.points({
				id: tracker.id,
				asset: tracker.source,
				tracker: models,
				changed: () => {
					this.#progressed();
				},
			});
			// The end of the analysis is shown at once, a failure too.
			analysis.done.then(
				() => {
					this.#options.changed();
				},
				() => {
					this.#options.changed();
				},
			);
			const analyzing: Analyzing = {
				key,
				asset: tracker.source,
				blob,
				models,
				analysis,
			};
			listed.set(key, analyzing);
			file.analyzing = analyzing;
		} catch (error) {
			file.problem = {
				fault: "points",
				message: error instanceof Error ? error.message : String(error),
			};
		}
		return file;
	}

	/** The Blob a file is tracked by: none when the points don't depend on it (`pointsOfBlob`). */
	#blobOf(source: string): Blob | undefined {
		return this.#options.pointsOfBlob === false ? undefined : this.#media.file(source);
	}

	/** A number per file, the same for the same Blob: a replaced file has another one. */
	#blobId(blob: Blob | undefined): number {
		if (blob === undefined) return 0;
		let id = this.#blobIds.get(blob);
		if (id === undefined) {
			this.#blobCount += 1;
			id = this.#blobCount;
			this.#blobIds.set(blob, id);
		}
		return id;
	}

	/** An analysis of `key` the plan listed before, or one kept since, taken out of the kept ones. */
	#takeAnalysis(key: string): Analyzing | undefined {
		const listed = this.#listed.get(key);
		if (listed) return listed;
		const at = this.#kept.findIndex((kept) => kept.key === key);
		if (at < 0) return undefined;
		const [kept] = this.#kept.splice(at, 1);
		return kept;
	}

	/**
	 * Keeps the analyses the plan no longer lists: a finished one is kept, the last few of them,
	 * and an unfinished one is closed. The kept ones are closed when they are pushed out.
	 */
	#retain(listed: Map<string, Analyzing>): void {
		for (const [key, analyzing] of this.#listed) {
			if (listed.has(key)) continue;
			if (analyzing.analysis.finished) this.#kept.push(analyzing);
			else analyzing.analysis.close();
		}
		this.#listed = listed;
		const bytes = () => this.#kept.reduce((total, kept) => total + kept.analysis.bytes, 0);
		while (this.#kept.length > 0 && (this.#kept.length > KEPT_COUNT || bytes() > KEPT_BYTES)) {
			this.#kept.shift()?.analysis.close();
		}
	}

	/** The models a file's analysis and a live tracker run: the same options, as `Tracker` takes them. */
	#setup(tracker: PlanTracker): TrackerOptions {
		return {
			urls: this.#options.urls,
			hands: tracker.hands,
			body: tracker.body,
			face: tracker.face,
			quality: tracker.quality,
			people: tracker.people,
			gpu: tracker.gpu,
			loadScript: this.#options.loadScript,
			createWorker: this.#options.createWorker,
		};
	}

	/** Called as an analysis changes: at most `PROGRESS_INTERVAL_MS` apart, for the progress shown. */
	#progressed(): void {
		const now = this.#now();
		if (now - this.#lastChanged < PROGRESS_INTERVAL_MS) return;
		this.#lastChanged = now;
		this.#options.changed();
	}

	/**
	 * Resolves once every file the plan lists is analysed (`ready`'s promise is about the files
	 * `sync` gave): rejects with the first failure's sentence.
	 */
	ready(): Promise<void> {
		return Promise.all(
			this.#files.map((file) => {
				if (file.analyzing) return file.analyzing.analysis.done;
				return Promise.reject(
					new Error(file.problem?.message ?? "Tracking can't read this file."),
				);
			}),
		).then(() => undefined);
	}

	/**
	 * Gives the plan's file trackers their points for `inputs`: the seconds of each file's video
	 * (`trackerSeconds`, 0 for an image), read from its analysis with that frame's smoothing. Called
	 * for each frame before it is recorded. A file's values are given when they change, and in full
	 * when the plan, its list of trackers, or the analysis a set is read from is new to the plan.
	 * A file whose Blob is no longer the one listed (replaced, or there now) lists the trackers again.
	 */
	beforeFrame(plan: TrackingPlan, inputs: FrameInputs): void {
		if (this.#stopped || this.#files.length === 0) return;
		if (this.#files.some((file) => file.blob !== this.#blobOf(file.tracker.source))) {
			this.sync(this.#plan, { cameras: this.#cameras });
		}
		const frames = plan.trackerSeconds(inputs);
		let given = this.#given.get(plan);
		if (given?.trackers !== plan.trackers) {
			given = { trackers: plan.trackers, sets: new Map() };
			this.#given.set(plan, given);
		}
		for (const file of this.#files) {
			const frame = frames[file.index];
			const seconds = file.tracker.kind === "image" ? 0 : (frame?.seconds ?? Number.NaN);
			const smoothing = Number.isFinite(frame?.smoothing) ? (frame?.smoothing ?? 0) : 0;
			for (let person = 0; person < file.tracker.people; person++) {
				for (const set of setsOf(file.tracker)) {
					const key = `${String(file.index)}:${String(person)}:${set}`;
					const reader = this.#readerFor(file, set);
					let entry = given.sets.get(key);
					const fresh = entry === undefined || entry.analysis !== reader;
					entry ??= { out: new Float32Array(setLength(set)), analysis: reader };
					entry.analysis = reader;
					given.sets.set(key, entry);
					let changed = fresh;
					if (reader) {
						changed =
							reader.read(seconds, person, set, smoothing, entry.out) || changed;
					} else if (fresh) {
						entry.out.fill(0);
					}
					if (changed) plan.setTracking(file.index, person, trackingSets[set], entry.out);
				}
			}
		}
	}

	/**
	 * The analysis a file's set is read from: its own once it is finished. Until then, the
	 * finished analysis of the same file, with the same people, whose models give the set, if
	 * there is one; else its own, which answers the frames it has analysed.
	 */
	#readerFor(file: FileTrack, set: TrackingSet): FilePoints | undefined {
		const own = file.analyzing;
		if (!own) return undefined;
		if (own.analysis.finished) return own.analysis;
		const others = [...this.#listed.values(), ...this.#kept];
		const found = others.find(
			(other) =>
				other.analysis.finished &&
				other.asset === own.asset &&
				other.blob === own.blob &&
				other.models.people === own.models.people &&
				modelGives(other.models, set),
		);
		return found?.analysis ?? own.analysis;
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
		const cameras = this.#order.map((entry) => ({
			index: entry.index,
			status: {
				id: entry.tracker.id,
				source: entry.tracker.source,
				state:
					entry.problem !== undefined
						? { ...entry.problem, state: "failed" as const }
						: entry.state,
			},
		}));
		const files = this.#files.map((file) => ({
			index: file.index,
			status: {
				id: file.tracker.id,
				source: file.tracker.source,
				state:
					file.problem !== undefined
						? { ...file.problem, state: "failed" as const }
						: (file.analyzing?.analysis.state ?? { state: "loading" }),
			},
		}));
		return [...cameras, ...files].sort((a, b) => a.index - b.index).map((item) => item.status);
	}

	/** Closes every worker and analysis, and gives every camera back. Nothing runs after it. */
	stop(): void {
		if (this.#stopped) return;
		this.#stopped = true;
		for (const entry of this.#entries.values()) this.#close(entry);
		for (const analyzing of this.#listed.values()) analyzing.analysis.close();
		for (const analyzing of this.#kept) analyzing.analysis.close();
		this.#listed = new Map();
		this.#kept = [];
		this.#entries = new Map();
		this.#order = [];
		this.#files = [];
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
		const camera = cameraOf(tracker.source);
		if (!camera) {
			entry.problem = { fault: "other", message: `Tracking can't read ${tracker.source}.` };
			return entry;
		}
		entry.camera = camera;
		entry.release = this.#options.media.useCameras(
			[camera.device],
			(notice: CameraNotice | undefined) => {
				entry.problem = notice ? { fault: "camera", message: notice.message } : undefined;
				this.#options.changed();
			},
		);
		try {
			entry.worker = new Tracker(
				{
					urls: this.#options.urls,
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
			entry.problem = {
				fault: "other",
				message: error instanceof Error ? error.message : String(error),
			};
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
