import { afterAll, beforeAll, describe, expect, test } from "bun:test";

import type { FrameInputs, Tracker as PlanTracker, TrackerFrame } from "../../core";
import type { CameraNotice } from "../camera";
import { Analysis } from "./analysis";
import { trackingUrls } from "./files";
import { Tracking, type TrackingMedia, type TrackingOptions, type TrackingPlan } from "./manager";
import type { FromWorker, ToWorker } from "./messages";
import { loadPoints } from "./point-tracks";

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

/** A video of the clip, which tracks a hand as the camera does. */
const VIDEO: PlanTracker = {
	...CAMERA,
	id: "v",
	source: "clip",
	kind: "video",
};

type Call = { tracker: number; person: number; set: number; values: Float32Array };

/** A file the media holds: its frames, 30 a second, and whether it is there and which Blob it is. */
type FileState = { frames: number; missing: boolean; blob: Blob };

/** A media that has the cameras the test names, counts the leases, and has the files it's given. */
function fakeMedia() {
	const pictures = new Map<string, { version: number; source: unknown }>();
	const leases: string[][] = [];
	const released: string[][] = [];
	const files: FileState = { frames: 0, missing: false, blob: new Blob(["clip"]) };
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
		frames: async function* (_asset: string, signal?: AbortSignal) {
			if (files.missing) throw new Error("clip has no file.");
			for (let i = 0; i < files.frames; i++) {
				if (signal?.aborted) return;
				await Promise.resolve();
				const frame = new FakeFrame(undefined, { timestamp: 0 }) as unknown as VideoFrame;
				yield { frame, start: i / FPS, end: (i + 1) / FPS };
			}
		},
		info: () => ({ width: 640, height: 480, duration: files.frames / FPS }),
		file: () => (files.missing ? undefined : files.blob),
	};
	return {
		media: media as unknown as TrackingMedia,
		leases,
		released,
		files,
		show: (device: string, version: number) => {
			pictures.set(device, { version, source: { device, version } });
		},
	};
}

const FPS = 30;

/**
 * A plan that records what it is given. Its trackers can be changed between syncs. `seconds` gives
 * each tracker's seconds and smoothing for a frame (none: NaN, and no smoothing).
 */
function fakePlan(
	trackers: PlanTracker[],
	smoothing = Number.NaN,
	seconds: (inputs: FrameInputs) => TrackerFrame[] = () =>
		trackers.map(() => ({ seconds: Number.NaN, smoothing: Number.NaN })),
) {
	const calls: Call[] = [];
	const plan: TrackingPlan = {
		trackers,
		setTracking: (tracker, person, set, values) => {
			calls.push({ tracker, person, set, values: Float32Array.from(values) });
		},
		trackerSmoothing: () => smoothing,
		trackerSeconds: seconds,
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
		urls: trackingUrls("/tracking"),
		changed: () => {
			changes++;
		},
		clock: () => now,
		points: (file) => new Analysis({ media: media.media, ...file }),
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

	test("a plan with only files, and cameras not wanted, leases no camera", () => {
		const { tracking, media } = setup();
		const { plan } = fakePlan([CAMERA, { ...VIDEO }]);
		media.files.frames = 3;
		tracking.sync(plan, { cameras: false });
		expect(media.leases).toEqual([]);
		expect(tracking.states.map((status) => status.source)).toEqual(["clip"]);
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
			fault: "camera",
		});
		notify?.(undefined);
		expect(tracking.states[0]?.state).toEqual({ state: "loading" });
		tracking.stop();
	});
});

/** Answers the frames a worker is sent, `limit` at a time at most, with a hand at `x(seconds)`. */
async function pump(
	worker: FakeWorker,
	x: (seconds: number) => number,
	limit = Number.POSITIVE_INFINITY,
): Promise<void> {
	const answered = new Set<number>();
	for (let round = 0; round < 10_000 && answered.size < limit; round++) {
		await settle();
		const sent = worker.posted.filter(
			(message): message is Extract<ToWorker, { op: "frame" }> => message.op === "frame",
		);
		const pending = sent.filter((message) => !answered.has(message.id));
		if (pending.length === 0) return;
		for (const message of pending) {
			if (answered.size >= limit) return;
			answered.add(message.id);
			worker.emit(handResult(message.id, message.time, x(message.time / 1000)));
		}
	}
}

/** A worker is ready once the test says so, as the page's script says it is. */
async function startWorker(workers: FakeWorker[], at = 0): Promise<FakeWorker> {
	await settle();
	const worker = workers[at];
	if (!worker) throw new Error("no worker was made");
	worker.emit({ op: "ready", gpu: false });
	return worker;
}

describe("Tracking of files", () => {
	test("a video is analysed once for the trackers that name it, and beforeFrame gives each frame's points", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 6;
		const seconds = (inputs: FrameInputs): TrackerFrame[] => [
			{ seconds: inputs.time, smoothing: Number.NaN },
			{ seconds: inputs.time, smoothing: Number.NaN },
		];
		const { plan, calls } = fakePlan([VIDEO, { ...VIDEO, id: "w" }], Number.NaN, seconds);
		tracking.sync(plan);
		const worker = await startWorker(workers, 0);
		await pump(worker, () => 0.2);
		await tracking.ready();
		expect(workers).toHaveLength(1);
		// Frame 3 starts at 0.1 seconds: a frame of 30 a second, the hand at x 0.2.
		tracking.beforeFrame(plan, { time: 0.1, delta: 1 / 60, frame: 6 });
		const right = calls.filter((call) => call.set === 2);
		expect(right.map((call) => call.tracker).sort()).toEqual([0, 1]);
		for (const call of right) expect(call.values[0]).toBeCloseTo(0.2, 5);
		tracking.stop();
	});

	test("a frame not analysed yet isn't seen, and a finished file answers any second", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 30;
		const seconds = (inputs: FrameInputs): TrackerFrame[] => [
			{ seconds: inputs.time, smoothing: Number.NaN },
		];
		const { plan, calls } = fakePlan([VIDEO], Number.NaN, seconds);
		tracking.sync(plan);
		const worker = await startWorker(workers, 0);
		await pump(worker, () => 0.4, 3);
		const seenAt = (time: number) => {
			tracking.beforeFrame(plan, { time, delta: 1 / 60, frame: 0 });
			return calls.filter((call) => call.set === 2).at(-1)?.values[0] ?? 0;
		};
		// Three frames are analysed (0 to 0.1 seconds): later times aren't seen yet.
		expect(seenAt(0.05)).toBeCloseTo(0.4, 5);
		expect(seenAt(0.5)).toBe(0);
		await pump(worker, () => 0.4);
		await tracking.ready();
		expect(seenAt(0.5)).toBeCloseTo(0.4, 5);
		tracking.stop();
	});

	test("a file that isn't there fails with its sentence, in ready and in the state", async () => {
		const { tracking, media } = setup();
		media.files.missing = true;
		const { plan } = fakePlan([VIDEO]);
		tracking.sync(plan);
		await settle();
		await expect(tracking.ready()).rejects.toThrow("clip has no file.");
		expect(tracking.states[0]?.state).toEqual({
			state: "failed",
			message: "clip has no file.",
			progress: 0,
			fault: "other",
		});
		tracking.stop();
	});

	test("an analysis kept after an undo is reused without analysing again", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 3;
		const { plan } = fakePlan([VIDEO]);
		tracking.sync(plan);
		const worker = await startWorker(workers, 0);
		await pump(worker, () => 0.2);
		await tracking.ready();
		tracking.sync(fakePlan([]).plan);
		tracking.sync(plan);
		await tracking.ready();
		expect(workers).toHaveLength(1);
		tracking.stop();
	});

	test("a replaced file is analysed again, and the old analysis is kept", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 3;
		const { plan } = fakePlan([VIDEO]);
		tracking.sync(plan);
		const first = await startWorker(workers, 0);
		await pump(first, () => 0.2);
		await tracking.ready();
		media.files.blob = new Blob(["second"]);
		tracking.sync(plan);
		await settle();
		expect(workers).toHaveLength(2);
		const second = await startWorker(workers, 1);
		await pump(second, () => 0.3);
		await tracking.ready();
		expect(tracking.states[0]?.state).toEqual({
			state: "running",
			gpu: false,
			progress: 1,
		});
		tracking.stop();
	});

	test("a new model starts its own analysis, and the old one is read until it is done", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 6;
		const seconds = (inputs: FrameInputs): TrackerFrame[] => [
			{ seconds: inputs.time, smoothing: Number.NaN },
		];
		const { plan } = fakePlan([VIDEO], Number.NaN, seconds);
		tracking.sync(plan);
		const first = await startWorker(workers, 0);
		await pump(first, () => 0.2);
		await tracking.ready();
		// A body is now read as well: a new analysis, whose body isn't analysed yet.
		const more = { ...VIDEO, body: true, sets: [0, 1, 2] };
		const edited = fakePlan([more], Number.NaN, seconds);
		tracking.sync(edited.plan);
		await settle();
		expect(workers).toHaveLength(2);
		tracking.beforeFrame(edited.plan, { time: 0.1, delta: 1 / 60, frame: 0 });
		const right = edited.calls.filter((call) => call.set === 2).at(-1);
		expect(right?.values[0]).toBeCloseTo(0.2, 5);
		tracking.stop();
	});

	test("an image is analysed once, and its points are read at any time", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 1;
		const { plan, calls } = fakePlan([{ ...VIDEO, kind: "image" }]);
		tracking.sync(plan);
		const worker = await startWorker(workers, 0);
		await pump(worker, () => 0.7);
		await tracking.ready();
		tracking.beforeFrame(plan, { time: 12, delta: 1 / 60, frame: 720 });
		expect(calls.filter((call) => call.set === 2).at(-1)?.values[0]).toBeCloseTo(0.7, 5);
		tracking.stop();
	});

	test("an analysis's progress asks for a draw at most each 100 ms, and once when it is done", async () => {
		const { tracking, workers, media, changes, setNow } = setup();
		media.files.frames = 6;
		const { plan } = fakePlan([VIDEO]);
		tracking.sync(plan);
		const worker = await startWorker(workers, 0);
		// The page's clock stands still: the pictures recorded in one tick ask for one draw.
		await pump(worker, () => 0.2, 4);
		await settle();
		const during = changes();
		expect(during).toBeLessThanOrEqual(2);
		setNow(1000);
		await pump(worker, () => 0.2);
		await tracking.ready();
		// Done asks for a draw whatever the clock says.
		expect(changes()).toBeGreaterThan(during);
		tracking.stop();
	});

	test("NaN seconds are the defaults: nothing seen", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 3;
		const { plan, calls } = fakePlan([VIDEO]);
		tracking.sync(plan);
		const worker = await startWorker(workers, 0);
		await pump(worker, () => 0.2);
		await tracking.ready();
		tracking.beforeFrame(plan, { time: 0.1, delta: 1 / 60, frame: 0 });
		const right = calls.filter((call) => call.set === 2).at(-1);
		expect(right?.values[0]).toBe(0);
		tracking.stop();
	});

	test("a file replaced is listed again by the next frame, without a sync", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 3;
		const { plan } = fakePlan([VIDEO]);
		tracking.sync(plan);
		const first = await startWorker(workers, 0);
		await pump(first, () => 0.2);
		await tracking.ready();
		media.files.blob = new Blob(["second"]);
		tracking.beforeFrame(plan, { time: 0, delta: 1 / 60, frame: 0 });
		await settle();
		expect(workers).toHaveLength(2);
		tracking.stop();
	});

	test("a file that was missing is analysed by the next frame once it is there", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 3;
		media.files.missing = true;
		const { plan } = fakePlan([VIDEO]);
		tracking.sync(plan);
		await settle();
		expect(tracking.states[0]?.state).toMatchObject({ state: "failed" });
		media.files.missing = false;
		tracking.beforeFrame(plan, { time: 0, delta: 1 / 60, frame: 0 });
		await settle();
		expect(workers).toHaveLength(1);
		const worker = await startWorker(workers, 0);
		await pump(worker, () => 0.2);
		await tracking.ready();
		tracking.stop();
	});

	test("two plans taking turns each get their own seconds, though they share the analysis", async () => {
		const { tracking, workers, media } = setup();
		media.files.frames = 9;
		const seconds = (inputs: FrameInputs): TrackerFrame[] => [
			{ seconds: inputs.time, smoothing: Number.NaN },
		];
		// The hand's x is the picture's own time, so a read says which frame it gave.
		const preview = fakePlan([{ ...VIDEO }], Number.NaN, seconds);
		const exported = fakePlan([{ ...VIDEO }], Number.NaN, seconds);
		tracking.sync(preview.plan);
		const worker = await startWorker(workers, 0);
		await pump(worker, (time) => time);
		await tracking.ready();
		const last = (calls: Call[]) => calls.filter((call) => call.set === 2).at(-1)?.values[0];
		const at = (plan: TrackingPlan, time: number) => {
			tracking.beforeFrame(plan, { time, delta: 1 / 60, frame: 0 });
		};

		at(preview.plan, 0.1);
		expect(last(preview.calls)).toBeCloseTo(0.1, 5);
		// The export's plan is new: it is given its own frame, then the preview's frame is given to it again.
		at(exported.plan, 0.2);
		expect(last(exported.calls)).toBeCloseTo(0.2, 5);
		at(preview.plan, 0.2);
		expect(last(preview.calls)).toBeCloseTo(0.2, 5);
		at(exported.plan, 0.1);
		expect(last(exported.calls)).toBeCloseTo(0.1, 5);
		at(preview.plan, 0.1);
		expect(last(preview.calls)).toBeCloseTo(0.1, 5);
		tracking.stop();
	});

	test("a file loaded from an export's points gives a plan what its analysis gave, frame by frame", async () => {
		const media = fakeMedia();
		media.files.frames = 9;
		const seconds = (inputs: FrameInputs): TrackerFrame[] => [
			{ seconds: inputs.time, smoothing: 0.5 },
		];
		const workers: FakeWorker[] = [];
		const options = {
			media: media.media,
			urls: trackingUrls("/tracking"),
			changed: () => undefined,
			loadScript: () => Promise.resolve("self.worker = true;"),
			createWorker: () => {
				const worker = new FakeWorker();
				workers.push(worker);
				return worker as unknown as Worker;
			},
		};
		// The editor's host: an analysis of the file, kept so that its points can be exported.
		const analyses: Analysis[] = [];
		const analyzing = new Tracking({
			...options,
			points: (file) => {
				const analysis = new Analysis({ media: media.media, ...file });
				analyses.push(analysis);
				return analysis;
			},
		});
		const made = fakePlan([VIDEO], Number.NaN, seconds);
		analyzing.sync(made.plan);
		const worker = await startWorker(workers, 0);
		await pump(worker, (time) => time);
		await analyzing.ready();
		const analysis = analyses[0];
		if (!analysis) throw new Error("no analysis was made");
		const bytes = await analysis.points.encode();

		// The export's host: the same file, loaded from its address.
		let binary = "";
		for (const byte of bytes) binary += String.fromCharCode(byte);
		const loaded = new Tracking({
			...options,
			points: () => loadPoints(`data:application/octet-stream;base64,${btoa(binary)}`),
		});
		const exported = fakePlan([VIDEO], Number.NaN, seconds);
		loaded.sync(exported.plan);
		await loaded.ready();
		// The points an export writes are the listed file's, for its picture and models only.
		expect(analyzing.pointsOf(VIDEO)).toBe(analysis.points);
		expect(analyzing.pointsOf({ ...VIDEO, source: "other" })).toBeUndefined();
		expect(loaded.pointsOf(VIDEO)?.people).toBe(VIDEO.people);

		/** The values a frame at `time` gave a plan, as it was given them. */
		const frame = (tracking: Tracking, plan: TrackingPlan, calls: Call[], time: number) => {
			const before = calls.length;
			tracking.beforeFrame(plan, { time, delta: 1 / 60, frame: 0 });
			return calls
				.slice(before)
				.map((call) => [call.tracker, call.person, call.set, [...call.values]]);
		};
		for (const time of [0, 0.1, 0.2, 0.25]) {
			const fromAnalysis = frame(analyzing, made.plan, made.calls, time);
			expect(fromAnalysis.length).toBeGreaterThan(0);
			expect(frame(loaded, exported.plan, exported.calls, time)).toEqual(fromAnalysis);
		}
		analyzing.stop();
		loaded.stop();
	});
});
