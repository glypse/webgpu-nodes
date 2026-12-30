import { describe, expect, test } from "bun:test";

import type { FrameInputs, MediaInfo, Tracker as PlanTracker, TrackerFrame } from "../../core";
import { ElementTracking, type ElementTrackingProblem, type TrackingLike } from "./element";
import type { TrackingMedia, TrackingOptions, TrackingPlan, TrackingStatus } from "./manager";
import type { TrackingUrls } from "./messages";
import type { FilePoints } from "./point-tracks";
import type { TrackingFault } from "./tracker";

const VIDEO: PlanTracker = {
	id: "v",
	source: "clip",
	kind: "video",
	hands: true,
	body: false,
	face: false,
	sets: [1],
	quality: "lite",
	people: 1,
	gpu: true,
};

const CAMERA: PlanTracker = { ...VIDEO, id: "c", source: "camera:mirror:", kind: "camera" };

const URLS: TrackingUrls = { worker: "w.js", loader: "l.js", binary: "b.wasm", hands: "h.task" };

const FRAME = { frame: 3 } as unknown as FrameInputs;

/** A plan with the trackers the test names; it counts what it is given. */
function fakePlan(trackers: PlanTracker[]): TrackingPlan {
	return {
		trackers,
		setTracking: () => undefined,
		trackerSmoothing: () => Number.NaN,
		trackerSeconds: (): TrackerFrame[] =>
			trackers.map(() => ({ seconds: Number.NaN, smoothing: Number.NaN })),
	};
}

/** A media with the cameras and leases the test counts; a file is there once `file.blob` is set. */
function fakeMedia(file: { blob?: Blob } = {}) {
	const leases: string[][] = [];
	const released: string[][] = [];
	const media = {
		cameras: { picture: () => undefined },
		useCameras: (devices: readonly string[]) => {
			leases.push([...devices]);
			return () => {
				released.push([...devices]);
			};
		},
		frames: () => undefined,
		info: () => ({ width: 1, height: 1, duration: 0 }),
		file: () => file.blob,
	};
	return { media: media as unknown as TrackingMedia, file, leases, released };
}

/** Points that are there at once, as a points file the export loaded is. */
function readyPoints(): FilePoints {
	return {
		state: { state: "ready", progress: 1 },
		progress: 1,
		finished: true,
		done: Promise.resolve(),
		bytes: 0,
		media: undefined,
		points: undefined,
		read: () => false,
		close: () => undefined,
	};
}

/** A tracking the test drives: its states are the ones it is given, and it keeps what it was told. */
class FakeTracking implements TrackingLike {
	states: readonly TrackingStatus[] = [];
	readonly syncs: (boolean | undefined)[] = [];
	readonly calls: string[] = [];
	stopped = false;
	readonly options: TrackingOptions;

	constructor(options: TrackingOptions) {
		this.options = options;
	}

	sync(_plan: unknown, options?: { cameras?: boolean }): void {
		this.calls.push("sync");
		this.syncs.push(options?.cameras);
	}

	advance(): void {
		this.calls.push("advance");
	}

	beforeFrame(): void {
		this.calls.push("beforeFrame");
	}

	stop(): void {
		this.stopped = true;
	}
}

/** Makes a fake tracking and keeps it, for the test to drive. */
function fakeMaker() {
	const made: FakeTracking[] = [];
	return {
		made,
		make: (options: TrackingOptions) => {
			const tracking = new FakeTracking(options);
			made.push(tracking);
			return tracking;
		},
	};
}

function failed(id: string, source: string, fault: TrackingFault | "camera", message: string) {
	return { id, source, state: { state: "failed" as const, fault, message } };
}

describe("ElementTracking with a fake tracking", () => {
	test("the cameras flag reaches the tracking, and stop ends it", () => {
		const maker = fakeMaker();
		const tracking = new ElementTracking({
			plan: fakePlan([CAMERA]),
			media: fakeMedia().media,
			urls: URLS,
			pointUrls: {},
			changed: () => undefined,
			problem: () => undefined,
			make: maker.make,
		});
		tracking.sync(true);
		tracking.sync(false);
		tracking.stop();
		tracking.sync(true);
		expect(maker.made[0]?.syncs).toEqual([true, false]);
		expect(maker.made[0]?.stopped).toBe(true);
	});

	test("a frame advances the cameras, then gives the files their points, and none after stop", () => {
		const maker = fakeMaker();
		const tracking = new ElementTracking({
			plan: fakePlan([VIDEO]),
			media: fakeMedia().media,
			urls: URLS,
			pointUrls: {},
			changed: () => undefined,
			problem: () => undefined,
			make: maker.make,
		});
		tracking.draw(FRAME);
		expect(maker.made[0]?.calls).toEqual(["advance", "beforeFrame"]);
		tracking.stop();
		tracking.draw(FRAME);
		expect(maker.made[0]?.calls).toEqual(["advance", "beforeFrame"]);
	});

	test("a problem is reported once, and again only when it changes or is gone", () => {
		const maker = fakeMaker();
		const reported: (ElementTrackingProblem | undefined)[] = [];
		const tracking = new ElementTracking({
			plan: fakePlan([VIDEO]),
			media: fakeMedia().media,
			urls: URLS,
			pointUrls: {},
			changed: () => undefined,
			problem: (problem) => reported.push(problem),
			make: maker.make,
		});
		const tracker = maker.made[0];
		if (!tracker) throw new Error("no tracking was made");
		tracker.options.changed();
		expect(reported).toEqual([]);
		tracker.states = [failed("v", "clip", "files", "A tracking file couldn't be loaded.")];
		tracker.options.changed();
		tracker.options.changed();
		tracker.states = [failed("v", "clip", "wasm", "No WebAssembly.")];
		tracker.options.changed();
		tracker.states = [];
		tracker.options.changed();
		expect(reported).toEqual([
			{ problem: "files", message: "A tracking file couldn't be loaded." },
			{ problem: "wasm", message: "No WebAssembly." },
			undefined,
		]);
		tracking.stop();
	});

	test("a refused camera is not a tracking problem", () => {
		const maker = fakeMaker();
		const reported: (ElementTrackingProblem | undefined)[] = [];
		const tracking = new ElementTracking({
			plan: fakePlan([CAMERA]),
			media: fakeMedia().media,
			urls: URLS,
			pointUrls: {},
			changed: () => undefined,
			problem: (problem) => reported.push(problem),
			make: maker.make,
		});
		const tracker = maker.made[0];
		if (!tracker) throw new Error("no tracking was made");
		tracker.states = [failed("c", "camera:mirror:", "camera", "The camera refused.")];
		tracker.options.changed();
		expect(reported).toEqual([]);
		tracking.stop();
	});
});

describe("ElementTracking with the real tracking", () => {
	test("a file's points load once, though its Blob arrives after the start", () => {
		const media = fakeMedia();
		const loaded: string[] = [];
		const tracking = new ElementTracking({
			plan: fakePlan([VIDEO]),
			media: media.media,
			urls: URLS,
			pointUrls: { v: "/points/v.points" },
			changed: () => undefined,
			problem: () => undefined,
			load: (url) => {
				loaded.push(url);
				return readyPoints();
			},
		});
		tracking.sync(true);
		media.file.blob = new Blob(["clip"]);
		tracking.draw(FRAME);
		tracking.draw(FRAME);
		expect(loaded).toEqual(["/points/v.points"]);
		tracking.stop();
	});

	test("a loaded points file gives its picture's size and duration to a media that has none, and draws again", async () => {
		const held = new Map<string, MediaInfo>();
		const media = {
			useCameras: () => () => undefined,
			frames: () => undefined,
			info: (asset: string) => held.get(asset),
			file: () => undefined,
			report: (asset: string, _file: Blob | undefined, info: MediaInfo) => {
				held.set(asset, info);
			},
		} as unknown as TrackingMedia;
		let changed = 0;
		const points: FilePoints = {
			...readyPoints(),
			media: { width: 640, height: 360, duration: 2 },
		};
		const tracking = new ElementTracking({
			plan: fakePlan([VIDEO]),
			media,
			urls: URLS,
			pointUrls: { v: "/points/v.points" },
			changed: () => {
				changed += 1;
			},
			problem: () => undefined,
			load: () => points,
		});
		tracking.sync(true);
		await points.done;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(held.get("clip")).toEqual({ width: 640, height: 360, duration: 2 });
		expect(changed).toBeGreaterThan(0);
		tracking.stop();
	});

	test("a media's own size and duration stay when a points file is loaded", async () => {
		const own = { width: 1920, height: 1080, duration: 5 };
		let reports = 0;
		const media = {
			useCameras: () => () => undefined,
			frames: () => undefined,
			info: () => own,
			file: () => undefined,
			report: () => {
				reports += 1;
			},
		} as unknown as TrackingMedia;
		const points: FilePoints = {
			...readyPoints(),
			media: { width: 2, height: 2, duration: 1 },
		};
		const tracking = new ElementTracking({
			plan: fakePlan([VIDEO]),
			media,
			urls: URLS,
			pointUrls: { v: "/points/v.points" },
			changed: () => undefined,
			problem: () => undefined,
			load: () => points,
		});
		tracking.sync(true);
		await points.done;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(reports).toBe(0);
		tracking.stop();
	});

	test("a file with no points file is a points problem, and nothing else stops", () => {
		const reported: (ElementTrackingProblem | undefined)[] = [];
		let drawn = 0;
		const tracking = new ElementTracking({
			plan: fakePlan([VIDEO]),
			media: fakeMedia({ blob: new Blob(["clip"]) }).media,
			urls: URLS,
			pointUrls: {},
			changed: () => {
				drawn += 1;
			},
			problem: (problem) => reported.push(problem),
		});
		tracking.sync(true);
		tracking.draw(FRAME);
		expect(reported).toEqual([
			{ problem: "points", message: "The export has no points file for v." },
		]);
		expect(drawn).toBe(0);
		tracking.stop();
	});

	test("the cameras are leased while the element plays, and given back when it doesn't", () => {
		const media = fakeMedia();
		const tracking = new ElementTracking({
			plan: fakePlan([CAMERA]),
			media: media.media,
			urls: URLS,
			pointUrls: {},
			changed: () => undefined,
			problem: () => undefined,
		});
		tracking.sync(true);
		expect(media.leases).toEqual([[""]]);
		tracking.sync(false);
		expect(media.released).toEqual([[""]]);
		tracking.sync(true);
		expect(media.leases).toEqual([[""], [""]]);
		tracking.stop();
		expect(media.released).toEqual([[""], [""]]);
	});

	test("a camera tracker with no tracking files says why, once", () => {
		const reported: (ElementTrackingProblem | undefined)[] = [];
		const tracking = new ElementTracking({
			plan: fakePlan([CAMERA]),
			media: fakeMedia().media,
			urls: undefined,
			pointUrls: {},
			changed: () => undefined,
			problem: (problem) => reported.push(problem),
		});
		tracking.sync(true);
		tracking.sync(true);
		expect(reported.length).toBe(1);
		expect(reported[0]?.problem).toBe("other");
		tracking.stop();
	});
});
