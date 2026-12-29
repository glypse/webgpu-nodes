import { afterAll, beforeAll, describe, expect, test } from "bun:test";

import type { Tracker as PlanTracker } from "../../core";
import type { CameraNotice } from "../camera";
import { Tracking, type TrackingMedia, type TrackingOptions, type TrackingPlan } from "./manager";
import type { FromWorker, ToWorker } from "./messages";

/** A worker the test drives, as the tracker's worker. */
class FakeWorker {
	readonly posted: ToWorker[] = [];
	terminated = false;
	#listeners: ((event: unknown) => void)[] = [];

	postMessage(message: ToWorker): void {
		this.posted.push(message);
	}

	addEventListener(type: string, listener: (event: unknown) => void): void {
		if (type === "message") this.#listeners.push(listener);
	}

	terminate(): void {
		this.terminated = true;
	}

	emit(data: FromWorker): void {
		for (const listener of this.#listeners) listener({ data });
	}

	ops(): string[] {
		return this.posted.map((message) => message.op);
	}
}

/** Stands in for `VideoFrame`, which Bun doesn't have: the source and timestamp it was made with. */
class FakeFrame {
	closed = false;
	constructor(
		readonly source: unknown,
		readonly init: { timestamp: number },
	) {}
	close(): void {
		this.closed = true;
	}
}

const realFrame = Reflect.get(globalThis, "VideoFrame");
beforeAll(() => {
	Object.assign(globalThis, { VideoFrame: FakeFrame });
});
afterAll(() => {
	Object.assign(globalThis, { VideoFrame: realFrame });
});

const CAMERA: PlanTracker = {
	id: "a",
	source: "camera:mirror:",
	kind: "camera",
	hands: true,
	body: false,
	face: false,
	sets: [1, 2],
	quality: "lite",
	people: 1,
	gpu: true,
};

type Call = { tracker: number; person: number; set: number; values: Float32Array };

/** A media that has the cameras the test names, and counts the leases. */
function fakeMedia() {
	const pictures = new Map<string, { version: number; source: unknown }>();
	const leases: string[][] = [];
	const released: string[][] = [];
	const media = {
		cameras: {
			picture: (device: string) => {
				const picture = pictures.get(device);
				return picture && { ...picture, width: 640, height: 480 };
			},
		},
		useCameras: (devices: readonly string[]) => {
			leases.push([...devices]);
			return () => {
				released.push([...devices]);
			};
		},
	};
	return {
		media: media as unknown as TrackingMedia,
		leases,
		released,
		show: (device: string, version: number) => {
			pictures.set(device, { version, source: { device, version } });
		},
	};
}

/** A plan that records what it is given. Its trackers can be changed between syncs. */
function fakePlan(trackers: PlanTracker[], smoothing = Number.NaN) {
	const calls: Call[] = [];
	const plan: TrackingPlan = {
		trackers,
		setTracking: (tracker, person, set, values) => {
			calls.push({ tracker, person, set, values: Float32Array.from(values) });
		},
		trackerSmoothing: () => smoothing,
	};
	return { plan, calls };
}

/** Creates the tracking with fake workers, which are kept in order of creation. */
function setup(
	overrides: Pick<TrackingOptions, "listen"> & { loadScript?: () => Promise<string> } = {},
) {
	const workers: FakeWorker[] = [];
	const media = fakeMedia();
	let changes = 0;
	/** The page's clock in milliseconds: a camera runs on it, whatever the project's time. */
	let now = 0;
	const tracking = new Tracking({
		media: media.media,
		base: "/tracking",
		workerUrl: "/tracking/worker.js",
		changed: () => {
			changes++;
		},
		clock: () => now,
		listen: overrides.listen,
		loadScript: overrides.loadScript ?? (() => Promise.resolve("self.worker = true;")),
		createWorker: () => {
			const worker = new FakeWorker();
			workers.push(worker);
			return worker as unknown as Worker;
		},
	});
	return {
		tracking,
		workers,
		media,
		changes: () => changes,
		setNow: (ms: number) => {
			now = ms;
		},
	};
}

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

/** One hand, its wrist at x `x` and y 0.5, as a worker result. */
function handResult(id: number, time: number, x: number, handedness = 1) {
	const landmarks = new Float32Array(63);
	landmarks[0] = x;
	landmarks[1] = 0.5;
	// The middle knuckle, 0.3 above the wrist: a hand's size, which its match is within.
	landmarks[27] = x;
	landmarks[28] = 0.2;
	return {
		op: "result" as const,
		id,
		time,
		hands: {
			count: 1,
			landmarks,
			world: new Float32Array(63),
			handedness: new Float32Array([handedness, 0.9]),
		},
	};
}

/** Starts a camera tracker: its worker is made at the first picture, and it is ready when this returns. */
async function ready(
	tracking: Tracking,
	workers: FakeWorker[],
	media: ReturnType<typeof fakeMedia>,
	plan: TrackingPlan,
): Promise<FakeWorker> {
	media.show("", 1);
	tracking.sync(plan);
	tracking.advance();
	await settle();
	const worker = workers[0];
	if (!worker) throw new Error("no worker was made");
	worker.emit({ op: "ready", gpu: true });
	return worker;
}

describe("Tracking", () => {
	test("a plan with no trackers makes no worker and leases no camera", async () => {
		const { tracking, workers, media } = setup();
		const { plan } = fakePlan([]);
		tracking.sync(plan);
		tracking.advance();
		await settle();
		expect(workers).toHaveLength(0);
		expect(media.leases).toEqual([]);
		expect(tracking.states).toEqual([]);
	});

	test("a camera tracker leases its camera, starts at the first picture, and reports loading", async () => {
		const { tracking, workers, media } = setup();
		const { plan } = fakePlan([CAMERA]);
		media.show("", 1);
		tracking.sync(plan);
		expect(media.leases).toEqual([[""]]);
		expect(workers).toHaveLength(0);
		tracking.advance();
		await settle();
		expect(workers).toHaveLength(1);
		expect(tracking.states).toEqual([
			{ id: "a", source: "camera:mirror:", state: { state: "loading" } },
		]);
		tracking.stop();
	});

	test("a video or an image says it comes later, and makes no worker", () => {
		const { tracking, workers, media } = setup();
		const { plan } = fakePlan([
			{ ...CAMERA, id: "v", source: "video:clip.mp4", kind: "video" },
		]);
		tracking.sync(plan);
		expect(workers).toHaveLength(0);
		expect(media.leases).toEqual([]);
		expect(tracking.states[0]?.state).toEqual({
			state: "failed",
			message: "Tracking a video or an image comes later.",
		});
		tracking.stop();
	});

	test("one frame per camera version, timed by the page's clock", async () => {
		const { tracking, workers, media, setNow } = setup();
		const { plan } = fakePlan([CAMERA]);
		const worker = await ready(tracking, workers, media, plan);
		const frames = () => worker.posted.filter((message) => message.op === "frame");
		setNow(500);
		media.show("", 2);
		tracking.advance();
		setNow(533);
		tracking.advance();
		expect(frames()).toHaveLength(1);
		expect(frames()[0]).toMatchObject({ op: "frame", time: 500 });
		// The worker is busy with the frame at 500: the next version is dropped, not queued.
		setNow(600);
		media.show("", 3);
		tracking.advance();
		expect(frames()).toHaveLength(1);
		worker.emit({ op: "dropped", id: 1 });
		setNow(700);
		media.show("", 4);
		tracking.advance();
		expect(frames()).toHaveLength(2);
		expect(frames()[1]).toMatchObject({ op: "frame", time: 700 });
		tracking.stop();
	});

	test("a paused project settles: a result for a frame drawn for a change asks no more draws", async () => {
		const { tracking, workers, media, changes, setNow } = setup();
		const { plan } = fakePlan([CAMERA]);
		const worker = await ready(tracking, workers, media, plan);
		const frames = () => worker.posted.filter((message) => message.op === "frame");
		// The paused project draws once: a picture is offered, and its result asks for a draw.
		const before = changes();
		setNow(100);
		media.show("", 2);
		tracking.advance();
		worker.emit({ ...handResult(1, 100, 0.5) });
		expect(changes()).toBe(before + 1);
		// That draw offers the camera's newer picture, and its result asks for nothing more.
		setNow(133);
		media.show("", 3);
		tracking.advance();
		expect(frames()).toHaveLength(2);
		worker.emit({ ...handResult(2, 133, 0.6) });
		expect(changes()).toBe(before + 1);
		// A draw the project asks for itself (a seek, a resize) starts again from its own results.
		setNow(166);
		media.show("", 4);
		tracking.advance();
		worker.emit({ ...handResult(3, 166, 0.7) });
		expect(changes()).toBe(before + 2);
		tracking.stop();
	});

	test("a result is mirrored for a mirrored camera, and given to the plan's tracker", async () => {
		const { tracking, workers, media, changes } = setup();
		const { plan, calls } = fakePlan([CAMERA]);
		const worker = await ready(tracking, workers, media, plan);
		worker.emit(handResult(1, 500, 0.2));
		// The plan is given zeros at the sync, then the person's points from the result.
		const right = calls.filter((call) => call.set === 2);
		expect(right).toHaveLength(2);
		expect(right.at(-1)?.tracker).toBe(0);
		expect(right.at(-1)?.values[0]).toBeCloseTo(0.8, 5);
		expect(changes()).toBeGreaterThan(0);
		tracking.stop();
	});

	test("a listener hears each set the plan is given, and resend gives every current set again", async () => {
		const heard: { set: string; values: Float32Array }[] = [];
		const { tracking, workers, media } = setup({
			listen: (_tracker, _person, set, values) => {
				heard.push({ set, values: Float32Array.from(values) });
			},
		});
		const { plan } = fakePlan([CAMERA]);
		const worker = await ready(tracking, workers, media, plan);
		// The plan's zeros at the sync, then the person's points from the result: each set in turn.
		worker.emit(handResult(1, 500, 0.2));
		expect(heard.map((h) => h.set)).toEqual(["leftHand", "rightHand", "leftHand", "rightHand"]);
		const before = heard.length;
		tracking.resend();
		expect(heard.slice(before).map((h) => h.set)).toEqual(["leftHand", "rightHand"]);
		expect(heard.at(-1)?.values[0]).toBeCloseTo(0.8, 5);
		tracking.stop();
	});

	test("a plan's smoothing is used for the points, and NaN counts as none", async () => {
		// The same two pictures of a hand, a little apart: smoothed, the second stays behind its
		// raw place (mirrored, 0.79); with no smoothing, it is the raw place.
		const run = async (smoothing: number) => {
			const { tracking, workers, media } = setup();
			const { plan, calls } = fakePlan([CAMERA], smoothing);
			const worker = await ready(tracking, workers, media, plan);
			worker.emit(handResult(1, 500, 0.2));
			worker.emit(handResult(2, 533, 0.21));
			tracking.stop();
			return calls.filter((call) => call.set === 2).at(-1)?.values[0];
		};
		expect(await run(0)).toBeCloseTo(0.79, 5);
		const smoothed = await run(0.9);
		expect(smoothed).toBeGreaterThan(0.79);
		expect(smoothed).toBeLessThan(0.8);
		expect(await run(Number.NaN)).toBeCloseTo(0.79, 5);
	});

	test("two trackers run side by side, each values to its own index", async () => {
		const { tracking, workers, media } = setup();
		const second: PlanTracker = {
			...CAMERA,
			id: "b",
			source: "camera:plain:other",
			quality: "lite",
		};
		const { plan, calls } = fakePlan([CAMERA, second]);
		media.show("", 1);
		media.show("other", 1);
		tracking.sync(plan);
		tracking.advance();
		await settle();
		expect(workers).toHaveLength(2);
		workers[1]?.emit({ op: "ready", gpu: true });
		workers[1]?.emit(handResult(1, 500, 0.3));
		const given = calls.filter((call) => call.tracker === 1 && call.set === 2).at(-1);
		expect(given?.values[0]).toBeCloseTo(0.3, 5);
		tracking.stop();
	});

	test("a tracker kept across an edit keeps its worker and its people", async () => {
		const { tracking, workers, media } = setup();
		const first = fakePlan([CAMERA]);
		const worker = await ready(tracking, workers, media, first.plan);
		worker.emit(handResult(1, 500, 0.2));
		const edited = fakePlan([{ ...CAMERA }]);
		tracking.sync(edited.plan);
		expect(workers).toHaveLength(1);
		expect(worker.terminated).toBe(false);
		expect(media.leases).toHaveLength(1);
		// The values go to the edited plan at once, the same person.
		const given = edited.calls.filter((call) => call.set === 2).at(-1);
		expect(given?.values[0]).toBeCloseTo(0.8, 5);
		tracking.stop();
	});

	test("a changed setting restarts the tracker, and a removed one is closed", async () => {
		const { tracking, workers, media } = setup();
		const first = fakePlan([CAMERA]);
		const worker = await ready(tracking, workers, media, first.plan);
		tracking.sync(fakePlan([{ ...CAMERA, quality: "heavy" }]).plan);
		expect(worker.terminated).toBe(true);
		expect(media.released).toEqual([[""]]);
		media.show("", 2);
		tracking.advance();
		await settle();
		expect(workers).toHaveLength(2);
		tracking.sync(fakePlan([]).plan);
		expect(workers[1]?.terminated).toBe(true);
		expect(media.released).toEqual([[""], [""]]);
		tracking.stop();
	});

	test("closing while the script loads makes no worker", async () => {
		let release: (text: string) => void = () => undefined;
		const { tracking, workers, media } = setup({
			loadScript: () =>
				new Promise<string>((resolve) => {
					release = resolve;
				}),
		});
		const { plan } = fakePlan([CAMERA]);
		media.show("", 1);
		tracking.sync(plan);
		tracking.advance();
		tracking.stop();
		release("self.worker = true;");
		await settle();
		expect(workers).toHaveLength(0);
		expect(media.released).toEqual([[""]]);
	});

	test("a camera's notice says why it gives nothing, and clears when it's back", () => {
		const { tracking, media } = setup();
		let notify: ((notice: CameraNotice | undefined) => void) | undefined;
		const lease = media.media.useCameras;
		Object.assign(media.media, {
			useCameras: (devices: readonly string[], onNotice: typeof notify) => {
				notify = onNotice;
				return lease(devices);
			},
		});
		const { plan } = fakePlan([CAMERA]);
		tracking.sync(plan);
		notify?.({ problem: "refused", title: "Camera", message: "The camera was refused." });
		expect(tracking.states[0]?.state).toEqual({
			state: "failed",
			message: "The camera was refused.",
		});
		notify?.(undefined);
		expect(tracking.states[0]?.state).toEqual({ state: "loading" });
		tracking.stop();
	});
});
