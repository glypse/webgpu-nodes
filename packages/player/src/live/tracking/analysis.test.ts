import { describe, expect, test } from "bun:test";

import type { MediaLibrary } from "../../media";
import { Analysis } from "./analysis";
import type { FromWorker, ToWorker, TrackingSetup } from "./messages";
import type { TrackerOptions } from "./tracker";

/** A frame the test made: it records that it was closed. */
type FakeFrame = { closed: boolean; close(): void };

function fakeFrame(): VideoFrame {
	const frame: FakeFrame = {
		closed: false,
		close() {
			frame.closed = true;
		},
	};
	return frame as FakeFrame & VideoFrame;
}

/** What the fake worker answers for a frame: body centres (none for nobody), dropped or failed. */
type Answer = [number, number][] | "dropped" | "failed";

/** A worker that answers each frame by `answer`, from its index, in the order the frames come. */
class FakeWorker {
	readonly posted: ToWorker[] = [];
	terminated = false;
	readonly #listeners: ((event: unknown) => void)[] = [];
	readonly #answer: (index: number) => Answer;
	#index = 0;

	constructor(answer: (index: number) => Answer) {
		this.#answer = answer;
	}

	postMessage(message: ToWorker): void {
		this.posted.push(message);
		if (message.op === "init") {
			queueMicrotask(() => {
				this.emit({ op: "ready", gpu: false });
			});
		} else if (message.op === "frame") {
			const index = this.#index++;
			const { id, time, picture } = message;
			const answer = this.#answer(index);
			queueMicrotask(() => {
				picture.close();
				if (answer === "dropped") this.emit({ op: "dropped", id });
				else if (answer === "failed") {
					this.emit({ op: "failed", kind: "other", message: "the model broke" });
				} else this.emit(resultOf(id, time, answer));
			});
		}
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
}

/** The worker's answer for bodies at these centres: 33 points each, shoulders 0.1 apart. */
function resultOf(id: number, time: number, centres: [number, number][]): FromWorker {
	if (centres.length === 0) return { op: "result", id, time };
	const landmarks = new Float32Array(centres.length * 33 * 4);
	for (let b = 0; b < centres.length; b++) {
		const [cx = 0, cy = 0] = centres[b] ?? [];
		for (let p = 0; p < 33; p++) {
			const o = (b * 33 + p) * 4;
			landmarks[o] = p === 11 ? cx - 0.05 : p === 12 ? cx + 0.05 : cx;
			landmarks[o + 1] = cy;
			landmarks[o + 2] = 0;
			landmarks[o + 3] = 1;
		}
	}
	const world = new Float32Array(centres.length * 33 * 3);
	return {
		op: "result",
		id,
		time,
		body: { count: centres.length, landmarks, world },
	};
}

const SETUP: TrackingSetup = {
	base: "/tracking",
	hands: false,
	body: true,
	face: false,
	quality: "lite",
	people: 2,
	gpu: false,
};

/** The file every test's clip is: a Blob, so a replaced file is another Blob. */
const CLIP = new Blob(["clip"]);

/** A file of `count` pictures at `rate` a second, and the worker that tracks them. */
function setup(
	count: number,
	answer: (index: number) => Answer,
	rate = 30,
	file: () => Blob | undefined = () => CLIP,
) {
	const worker = new FakeWorker(answer);
	const frames: VideoFrame[] = [];
	const media = {
		frames: async function* (_asset: string, signal?: AbortSignal) {
			for (let i = 0; i < count; i++) {
				if (signal?.aborted) return;
				await Promise.resolve();
				const frame = fakeFrame();
				frames.push(frame);
				yield { frame, start: i / rate, end: (i + 1) / rate };
			}
		},
		info: () => ({ width: 640, height: 480, duration: count / rate }),
		file,
	} satisfies Pick<MediaLibrary, "frames" | "info" | "file">;
	const options: TrackerOptions = {
		...SETUP,
		workerUrl: "/tracking/worker.js",
		loadScript: () => Promise.resolve(""),
		createWorker: () => worker as unknown as Worker,
	};
	const analysis = new Analysis({
		media,
		asset: "clip",
		tracker: options,
	});
	return { analysis, worker, frames };
}

/** A read's output for a body: the x, y and seen of its first point. */
function bodyAt(
	analysis: Analysis,
	seconds: number,
	person: number,
	smoothing = 0,
): { x: number; y: number; seen: number; out: Float32Array } {
	const out = new Float32Array(33 * 8);
	analysis.read(seconds, person, "body", smoothing, out);
	// Point 0 is the nose; its y is y up, as the player takes it.
	return { x: out[0] ?? NaN, y: out[1] ?? NaN, seen: out[4] ?? NaN, out };
}

describe("analysis of a file", () => {
	test("every picture is tracked in order, and each frame reads its own points", async () => {
		const { analysis, frames } = setup(10, (i) => [[0.1 + 0.01 * i, 0.5]]);
		await analysis.done;
		expect(frames.every((frame) => (frame as unknown as FakeFrame).closed)).toBe(true);
		for (let i = 0; i < 10; i++) {
			const seen = bodyAt(analysis, i / 30, 0);
			expect(seen.x).toBeCloseTo(0.1 + 0.01 * i, 6);
			expect(seen.y).toBeCloseTo(0.5, 6);
			expect(seen.seen).toBe(1);
		}
		expect(analysis.progress).toBe(1);
		expect(analysis.state).toEqual({ state: "running", gpu: false, progress: 1 });
	});

	test("a picture the worker drops counts as nobody in it: the points are held, not seen", async () => {
		const { analysis } = setup(5, (i) => (i === 2 ? "dropped" : [[0.3, 0.6]]));
		await analysis.done;
		const dropped = bodyAt(analysis, 2 / 30, 0);
		expect(dropped.seen).toBe(0);
		expect(dropped.x).toBeCloseTo(0.3, 6);
		expect(bodyAt(analysis, 3 / 30, 0).seen).toBe(1);
	});

	test("two people keep their own points, each in its own slot", async () => {
		const { analysis } = setup(4, () => [
			[0.2, 0.5],
			[0.8, 0.5],
		]);
		await analysis.done;
		const first = bodyAt(analysis, 1 / 30, 0);
		const second = bodyAt(analysis, 1 / 30, 1);
		expect(first.x).toBeCloseTo(0.2, 6);
		expect(second.x).toBeCloseTo(0.8, 6);
	});

	test("a set not seen in the middle holds its positions, unseen, and isn't averaged across the gap", async () => {
		// Steps of 0.02: within the match limit even across the gap, so it is the same person.
		const { analysis } = setup(7, (i) => (i >= 3 && i <= 4 ? [] : [[0.1 + 0.02 * i, 0.5]]));
		await analysis.done;
		const before = bodyAt(analysis, 2 / 30, 0, 0);
		const gap = bodyAt(analysis, 3 / 30, 0, 1);
		const after = bodyAt(analysis, 5 / 30, 0, 1);
		expect(gap.seen).toBe(0);
		expect(gap.x).toBeCloseTo(before.x, 6);
		expect(after.seen).toBe(1);
		// Averaged over its run (frames 5 and 6, 0.20 and 0.22), never with the frames before the gap (0.14 and under).
		expect(after.x).toBeGreaterThan(0.2);
		expect(after.x).toBeLessThan(0.22);
	});

	test("smoothing 0 gives each frame's own points exactly", async () => {
		// Steps within the match limit, so one person all the way.
		const xs = [0.123, 0.13, 0.141, 0.155];
		const { analysis } = setup(xs.length, (i) => [[xs[i] ?? 0, 0.25]]);
		await analysis.done;
		xs.forEach((x, i) => {
			expect(bodyAt(analysis, i / 30, 0, 0).x).toBe(Math.fround(x));
		});
	});

	test("a steady straight movement is unchanged by smoothing away from the ends", async () => {
		const { analysis } = setup(60, (i) => [[0.1 + 0.005 * i, 0.5]]);
		await analysis.done;
		for (const smoothing of [0.25, 0.5, 1]) {
			for (let i = 12; i < 48; i++) {
				expect(bodyAt(analysis, i / 30, 0, smoothing).x).toBeCloseTo(0.1 + 0.005 * i, 5);
			}
		}
	});

	test("reading backwards gives what reading forwards gave", async () => {
		const { analysis } = setup(40, (i) => [[0.2 + 0.1 * Math.sin(i), 0.5]]);
		await analysis.done;
		const forward: number[] = [];
		for (let i = 0; i < 40; i++) forward.push(bodyAt(analysis, i / 30, 0, 0.7).x);
		for (let i = 39; i >= 0; i--) {
			expect(bodyAt(analysis, i / 30, 0, 0.7).x).toBe(forward[i] ?? NaN);
		}
	});

	test("before the first frame, the defaults; after the last, the last frame", async () => {
		const { analysis } = setup(3, (i) => [[0.1 * (i + 1), 0.5]]);
		await analysis.done;
		const before = bodyAt(analysis, -1, 0);
		expect(before.x).toBe(0);
		expect(before.seen).toBe(0);
		expect(bodyAt(analysis, 99, 0).x).toBeCloseTo(0.3, 6);
	});

	test("a read says whether its values differ from the last read into the same array", async () => {
		const { analysis } = setup(5, (i) => [[0.1 * (i + 1), 0.5]]);
		await analysis.done;
		const out = new Float32Array(33 * 8);
		expect(analysis.read(1 / 30, 0, "body", 0, out)).toBe(true);
		expect(analysis.read(1 / 30, 0, "body", 0, out)).toBe(false);
		expect(analysis.read(2 / 30, 0, "body", 0, out)).toBe(true);
		expect(analysis.read(2 / 30, 0, "body", 0.5, out)).toBe(true);
		expect(analysis.read(2 / 30, 0, "body", 0.5, out)).toBe(false);
	});

	test("a read that finds its values in the array writes nothing into it", async () => {
		const { analysis } = setup(5, (i) => [[0.1 * (i + 1), 0.5]]);
		await analysis.done;
		const out = new Float32Array(33 * 8);
		analysis.read(1 / 30, 0, "body", 0, out);
		out[0] = 42;
		expect(analysis.read(1 / 30, 0, "body", 0, out)).toBe(false);
		expect(out[0]).toBe(42);
	});

	test("the frame at the end of the last picture analysed isn't read until the next one is", async () => {
		const worker = new FakeWorker(() => [[0.5, 0.5]]);
		let release: () => void = () => undefined;
		const gate = new Promise<void>((resolve) => {
			release = resolve;
		});
		const media = {
			frames: async function* () {
				for (let i = 0; i < 5; i++) {
					// The fourth picture waits until the test has read the analysis so far.
					if (i === 3) await gate;
					await Promise.resolve();
					yield { frame: fakeFrame(), start: i / 30, end: (i + 1) / 30 };
				}
			},
			info: () => ({ width: 640, height: 480, duration: 5 / 30 }),
			file: () => CLIP,
		} satisfies Pick<MediaLibrary, "frames" | "info" | "file">;
		const analysis = new Analysis({
			media,
			asset: "clip",
			tracker: {
				...SETUP,
				workerUrl: "/tracking/worker.js",
				loadScript: () => Promise.resolve(""),
				createWorker: () => worker as unknown as Worker,
			},
		});
		await new Promise((resolve) => setTimeout(resolve, 20));
		// Pictures 0 and 1 are recorded: they cover up to 2/30, so the picture starting at 2/30 isn't.
		expect(analysis.progress).toBeCloseTo(2 / 30 / (5 / 30), 6);
		expect(bodyAt(analysis, 1 / 30, 0).seen).toBe(1);
		expect(bodyAt(analysis, 2 / 30, 0).seen).toBe(0);
		release();
		await analysis.done;
		expect(bodyAt(analysis, 2 / 30, 0).seen).toBe(1);
	});

	test("an array of the wrong length is refused", async () => {
		const { analysis } = setup(1, () => [[0.5, 0.5]]);
		await analysis.done;
		expect(() => analysis.read(0, 0, "body", 0, new Float32Array(3))).toThrow(RangeError);
	});

	test("a failing worker rejects done with its sentence, and its state says so", async () => {
		const { analysis } = setup(5, (i) => (i === 2 ? "failed" : [[0.5, 0.5]]));
		await expect(analysis.done).rejects.toThrow("Tracking stopped: the model broke");
		const state = analysis.state;
		expect(state.state).toBe("failed");
		expect(state).toMatchObject({ message: "Tracking stopped: the model broke" });
	});

	test("closing while the file is decoding ends it: the frames are closed and done rejects", async () => {
		const worker = new FakeWorker(() => [[0.5, 0.5]]);
		const frames: VideoFrame[] = [];
		let returned = false;
		const media = {
			frames: async function* (_asset: string, signal?: AbortSignal) {
				try {
					for (let i = 0; i < 2; i++) {
						const frame = fakeFrame();
						frames.push(frame);
						yield { frame, start: i / 30, end: (i + 1) / 30 };
					}
					await new Promise<void>((resolve) => {
						signal?.addEventListener(
							"abort",
							() => {
								resolve();
							},
							{ once: true },
						);
					});
				} finally {
					returned = true;
				}
			},
			info: () => undefined,
			file: () => CLIP,
		} satisfies Pick<MediaLibrary, "frames" | "info" | "file">;
		const analysis = new Analysis({
			media,
			asset: "clip",
			tracker: {
				...SETUP,
				workerUrl: "/tracking/worker.js",
				loadScript: () => Promise.resolve(""),
				createWorker: () => worker as unknown as Worker,
			},
		});
		await new Promise((resolve) => setTimeout(resolve, 20));
		analysis.close();
		await expect(analysis.done).rejects.toThrow("The analysis was closed.");
		expect(returned).toBe(true);
		expect(worker.terminated).toBe(true);
		expect(frames.every((frame) => (frame as unknown as FakeFrame).closed)).toBe(true);
	});

	test("a file replaced while it is analysed fails the analysis", async () => {
		let file = CLIP;
		// The file changes while the fourth picture is in the worker.
		const { analysis } = setup(
			10,
			(i) => {
				if (i === 3) file = new Blob(["replaced"]);
				return [[0.5, 0.5]];
			},
			30,
			() => file,
		);
		await expect(analysis.done).rejects.toThrow("The file was replaced while it was analysed.");
	});

	test("a minute of one body at 30 frames a second keeps the points that vary, packed", async () => {
		const { analysis } = setup(1800, () => [[0.5, 0.5]]);
		await analysis.done;
		// 33 points of x, y, depth, confidence, metres x, y, z (7 numbers) and a time and a flag per frame.
		const perFrame = 33 * 7 * 4 + 8 + 1;
		expect(analysis.bytes).toBeGreaterThanOrEqual(1800 * perFrame);
		expect(analysis.bytes).toBeLessThan(2 * 1800 * perFrame + 1024);
	});
});
