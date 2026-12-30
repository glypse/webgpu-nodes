import { describe, expect, test } from "bun:test";

import { trackingUrls } from "./files";
import type { FromWorker, ToWorker, TrackingSetup } from "./messages";
import { Tracker, type TrackerOptions, type TrackerState } from "./tracker";

const FILE_MISSING =
	"A tracking file couldn't be loaded: it is missing at its address, or that server doesn't let this page read it. Reload the page to try again.";

const NO_WORKER_POLICY =
	"This page's policy doesn't allow the tracking worker. Its worker-src (or script-src) must allow blob:, which is how the worker is started.";

/** A worker the test drives: it records what the client posts and sends what the test emits. */
class FakeWorker {
	readonly posted: { message: ToWorker; transfer: Transferable[] }[] = [];
	terminated = false;
	#listeners = new Map<string, ((event: unknown) => void)[]>();

	postMessage(message: ToWorker, transfer: Transferable[] = []): void {
		this.posted.push({ message, transfer });
	}

	addEventListener(type: string, listener: (event: unknown) => void): void {
		this.#listeners.set(type, [...(this.#listeners.get(type) ?? []), listener]);
	}

	terminate(): void {
		this.terminated = true;
	}

	emit(data: FromWorker): void {
		for (const listener of this.#listeners.get("message") ?? []) listener({ data });
	}

	error(): void {
		for (const listener of this.#listeners.get("error") ?? []) listener({});
	}

	/** The frames the client sent, by their ids. */
	frames(): number[] {
		return this.posted.flatMap(({ message }) => (message.op === "frame" ? [message.id] : []));
	}
}

type Picture = { closed: boolean; close(): void };

function picture(): Picture & VideoFrame {
	const frame: Picture = {
		closed: false,
		close() {
			frame.closed = true;
		},
	};
	return frame as Picture & VideoFrame;
}

/** Lets the script load, which is a promise: the worker is made in the turn after the picture. */
const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

const SETUP: TrackingSetup = {
	urls: trackingUrls("/tracking"),
	hands: true,
	body: false,
	face: false,
	quality: "lite",
	people: 1,
	gpu: true,
};

function harness(overrides: Partial<TrackerOptions> = {}) {
	const worker = new FakeWorker();
	const results: unknown[] = [];
	const states: TrackerState[] = [];
	let created = 0;
	const options: TrackerOptions = {
		...SETUP,
		loadScript: () => Promise.resolve("self.worker = true;"),
		createWorker: () => {
			created++;
			return worker as unknown as Worker;
		},
		...overrides,
	};
	const tracker = new Tracker(
		options,
		(result) => results.push(result),
		(state) => states.push(state),
	);
	return { tracker, worker, results, states, created: () => created };
}

const hands = {
	count: 1,
	landmarks: new Float32Array(63),
	world: new Float32Array(63),
	handedness: new Float32Array([1, 0.9]),
};

describe("Tracker", () => {
	test("a model that is on needs its address", () => {
		expect(
			() =>
				new Tracker(
					{ ...SETUP, body: true, urls: { ...SETUP.urls, body: { full: "/m.task" } } },
					() => undefined,
					() => undefined,
				),
		).toThrow("The body-lite model is on, but its tracking address is missing.");
	});

	test("needs at least one model", () => {
		expect(
			() =>
				new Tracker(
					{ ...SETUP, hands: false, body: false, face: false },
					() => undefined,
					() => undefined,
				),
		).toThrow("Choose at least one model");
	});

	test("starts the worker at the first picture, and says it is loading", async () => {
		const { tracker, worker, states, created } = harness();
		expect(created()).toBe(0);
		tracker.offer(picture(), 0);
		await settle();
		expect(created()).toBe(1);
		expect(states).toEqual([{ state: "loading" }]);
		expect(worker.posted[0]?.message).toEqual({ op: "init", ...SETUP });
	});

	test("a picture before the worker is ready is dropped, and closed", async () => {
		const { tracker, worker } = harness();
		const first = picture();
		tracker.offer(first, 0);
		await settle();
		const early = picture();
		tracker.offer(early, 33);
		await settle();
		expect(early.closed).toBe(true);
		expect(worker.frames()).toEqual([]);
		tracker.close();
	});

	test("sends one frame at a time, with its picture transferred, and dropped ones closed", async () => {
		const { tracker, worker, states } = harness();
		tracker.offer(picture(), 0);
		await settle();
		worker.emit({ op: "ready", gpu: true });
		expect(states.at(-1)).toEqual({ state: "running", gpu: true });

		const sent = picture();
		tracker.offer(sent, 100);
		await settle();
		expect(worker.frames()).toEqual([1]);
		expect(worker.posted.at(-1)?.transfer).toEqual([sent]);

		const busy = picture();
		tracker.offer(busy, 133);
		await settle();
		expect(busy.closed).toBe(true);
		expect(worker.frames()).toEqual([1]);
	});

	test("a result reaches the host, and the next picture is sent", async () => {
		const { tracker, worker, results } = harness();
		tracker.offer(picture(), 0);
		await settle();
		worker.emit({ op: "ready", gpu: false });
		tracker.offer(picture(), 100);
		await settle();
		worker.emit({ op: "result", id: 1, time: 100, hands });
		expect(results).toEqual([{ id: 1, time: 100, hands, body: undefined, face: undefined }]);
		tracker.offer(picture(), 133);
		await settle();
		expect(worker.frames()).toEqual([1, 2]);
	});

	test("a dropped frame frees the slot", async () => {
		const { tracker, worker } = harness();
		tracker.offer(picture(), 0);
		await settle();
		worker.emit({ op: "ready", gpu: true });
		tracker.offer(picture(), 100);
		await settle();
		worker.emit({ op: "dropped", id: 1 });
		tracker.offer(picture(), 133);
		await settle();
		expect(worker.frames()).toEqual([1, 2]);
	});

	test("a failure says what happened in a sentence, ends the worker, and closes later pictures", async () => {
		const { tracker, worker, states } = harness();
		tracker.offer(picture(), 0);
		await settle();
		worker.emit({ op: "failed", kind: "wasm", message: "CompileError" });
		expect(worker.terminated).toBe(true);
		const failed = states.at(-1);
		expect(failed?.state).toBe("failed");
		expect(failed && "message" in failed ? failed.message : "").toContain("wasm-unsafe-eval");
		const late = picture();
		tracker.offer(late, 200);
		await settle();
		expect(late.closed).toBe(true);
	});

	test("a file that can't load and a memory failure each get their own sentence", async () => {
		const { tracker, worker, states } = harness();
		tracker.offer(picture(), 0);
		await settle();
		worker.emit({ op: "failed", kind: "file", message: "404" });
		expect(states.at(-1)).toEqual({
			state: "failed",
			message:
				"A tracking file couldn't be loaded: it is missing at its address, or that server doesn't let this page read it. Reload the page to try again.",
			fault: "files",
		});
		const other = harness();
		other.tracker.offer(picture(), 0);
		await settle();
		other.worker.emit({ op: "failed", kind: "memory", message: "out of memory" });
		expect(other.states.at(-1)).toEqual({
			state: "failed",
			message:
				"The browser ran out of memory for tracking. Close other tabs, or track with fewer models.",
			fault: "memory",
		});
	});

	test("a worker that can't be made says so", async () => {
		const { tracker, states } = harness({
			createWorker: () => {
				throw new Error("SecurityError");
			},
		});
		tracker.offer(picture(), 0);
		await settle();
		const failed = states.at(-1);
		expect(failed?.state).toBe("failed");
		expect(failed && "message" in failed ? failed.message : "").toContain("worker-src");
	});

	test("a worker that stops after it started says so", async () => {
		const { tracker, worker, states } = harness();
		tracker.offer(picture(), 0);
		await settle();
		worker.error();
		expect(states.at(-1)?.state).toBe("failed");
		expect(worker.terminated).toBe(true);
		tracker.close();
	});

	test("reset is sent only to a ready worker", async () => {
		const { tracker, worker } = harness();
		tracker.reset();
		tracker.offer(picture(), 0);
		await settle();
		tracker.reset();
		expect(worker.posted.map(({ message }) => message.op)).toEqual(["init"]);
		worker.emit({ op: "ready", gpu: true });
		tracker.reset();
		expect(worker.posted.map(({ message }) => message.op)).toEqual(["init", "reset"]);
	});

	test("close ends the worker, and nothing is reported after it", async () => {
		const { tracker, worker, results, states } = harness();
		tracker.offer(picture(), 0);
		await settle();
		worker.emit({ op: "ready", gpu: true });
		tracker.offer(picture(), 100);
		await settle();
		const count = states.length;
		tracker.close();
		expect(worker.posted.at(-1)?.message).toEqual({ op: "close" });
		expect(worker.terminated).toBe(true);

		worker.emit({ op: "result", id: 1, time: 100, hands });
		worker.emit({ op: "failed", kind: "other", message: "late" });
		worker.error();
		expect(results).toEqual([]);
		expect(states.length).toBe(count);

		const after = picture();
		tracker.offer(after, 200);
		await settle();
		expect(after.closed).toBe(true);
		expect(() => {
			tracker.close();
		}).not.toThrow();
		expect(worker.posted.filter(({ message }) => message.op === "close")).toHaveLength(1);
	});

	test("closing before any picture makes no worker", async () => {
		const { tracker, created } = harness();
		tracker.close();
		tracker.offer(picture(), 0);
		await settle();
		expect(created()).toBe(0);
	});

	test("the worker runs from a blob made of the script, and the blob is revoked once the worker speaks", async () => {
		const addresses: string[] = [];
		const revoked: string[] = [];
		const revoke = URL.revokeObjectURL.bind(URL);
		URL.revokeObjectURL = (url: string) => {
			revoked.push(url);
			revoke(url);
		};
		try {
			const scripts: string[] = [];
			const { tracker, worker } = harness({
				loadScript: (url) => {
					scripts.push(url);
					return Promise.resolve("self.worker = true;");
				},
				createWorker: (url) => {
					addresses.push(url);
					return worker as unknown as Worker;
				},
			});
			tracker.offer(picture(), 0);
			await settle();
			expect(scripts).toEqual(["/tracking/worker.js"]);
			expect(addresses).toHaveLength(1);
			expect(addresses[0]?.startsWith("blob:")).toBe(true);
			expect(revoked).toEqual([]);
			worker.emit({ op: "ready", gpu: true });
			expect(revoked).toEqual(addresses);
			tracker.close();
		} finally {
			URL.revokeObjectURL = revoke;
		}
	});

	test("the addresses the worker is given are absolute against the page", async () => {
		Object.defineProperty(globalThis, "location", {
			value: { href: "https://site.test/app/editor" },
			configurable: true,
		});
		try {
			const { tracker, worker } = harness();
			tracker.offer(picture(), 0);
			await settle();
			expect(worker.posted[0]?.message).toEqual({
				op: "init",
				...SETUP,
				urls: trackingUrls("https://site.test/tracking"),
			});
			tracker.close();
		} finally {
			Reflect.deleteProperty(globalThis, "location");
		}
	});

	test.each(["error", "throw"])(
		"a worker the page's policy refuses from its blob address (by %s) starts from its own address, once, on the same origin",
		async (how) => {
			Object.defineProperty(globalThis, "location", {
				value: { href: "https://site.test/app/editor" },
				configurable: true,
			});
			try {
				const made: { address: string; worker: FakeWorker }[] = [];
				const states: TrackerState[] = [];
				const tracker = new Tracker(
					{
						...SETUP,
						loadScript: () => Promise.resolve("self.worker = true;"),
						createWorker: (address) => {
							const worker = new FakeWorker();
							made.push({ address, worker });
							if (how === "throw" && made.length === 1) throw new Error("refused");
							return worker as unknown as Worker;
						},
					},
					() => undefined,
					(state) => states.push(state),
				);
				tracker.offer(picture(), 0);
				await settle();
				expect(made.map((entry) => entry.address)[0]?.startsWith("blob:")).toBe(true);
				if (how === "error") made[0]?.worker.error();
				expect(made.map((entry) => entry.address).slice(1)).toEqual([
					"https://site.test/tracking/worker.js",
				]);
				made[1]?.worker.emit({ op: "ready", gpu: true });
				expect(states.at(-1)).toEqual({ state: "running", gpu: true });
				tracker.close();
			} finally {
				Reflect.deleteProperty(globalThis, "location");
			}
		},
	);

	test("a refused blob worker from another origin has no fallback, and says the policy refused it", async () => {
		Object.defineProperty(globalThis, "location", {
			value: { href: "https://site.test/app/editor" },
			configurable: true,
		});
		try {
			const made: FakeWorker[] = [];
			const states: TrackerState[] = [];
			const tracker = new Tracker(
				{
					...SETUP,
					urls: trackingUrls("https://files.test/tracking"),
					loadScript: () => Promise.resolve("self.worker = true;"),
					createWorker: () => {
						const worker = new FakeWorker();
						made.push(worker);
						return worker as unknown as Worker;
					},
				},
				() => undefined,
				(state) => states.push(state),
			);
			tracker.offer(picture(), 0);
			await settle();
			made[0]?.error();
			expect(made.length).toBe(1);
			expect(states.at(-1)).toEqual({
				state: "failed",
				fault: "worker",
				message: NO_WORKER_POLICY,
			});
			tracker.close();
		} finally {
			Reflect.deleteProperty(globalThis, "location");
		}
	});

	test("a script that can't be fetched says the file is missing, and makes no worker", async () => {
		const { tracker, states, created } = harness({
			loadScript: () => Promise.reject(new Error("HTTP 404")),
		});
		tracker.offer(picture(), 0);
		await settle();
		expect(created()).toBe(0);
		expect(states.at(-1)?.state).toBe("failed");
		expect(states.at(-1)).toEqual({
			state: "failed",
			message: FILE_MISSING,
			fault: "files",
		});
	});

	test("closing while the script loads makes no worker", async () => {
		let release: (text: string) => void = () => undefined;
		const { tracker, created, states } = harness({
			loadScript: () => new Promise<string>((resolve) => (release = resolve)),
		});
		tracker.offer(picture(), 0);
		tracker.close();
		release("self.worker = true;");
		await settle();
		expect(created()).toBe(0);
		expect(states).toEqual([{ state: "loading" }]);
	});
});

describe("Tracker.process", () => {
	test("waits for the worker, then gives every picture its result, in order, none dropped", async () => {
		const { tracker, worker } = harness();
		const first = tracker.process(picture(), 0);
		const second = tracker.process(picture(), 33);
		const third = tracker.process(picture(), 66);
		await settle();
		expect(worker.frames()).toEqual([]);
		worker.emit({ op: "ready", gpu: true });
		expect(worker.frames()).toEqual([1, 2, 3]);
		worker.emit({ op: "result", id: 2, time: 33, hands });
		worker.emit({ op: "dropped", id: 1 });
		worker.emit({ op: "result", id: 3, time: 66 });
		expect(await first).toEqual({ id: 1, time: 0 });
		expect(await second).toEqual({ id: 2, time: 33, hands, body: undefined, face: undefined });
		expect(await third).toEqual({
			id: 3,
			time: 66,
			hands: undefined,
			body: undefined,
			face: undefined,
		});
	});

	test("a picture given after the worker is ready goes straight to it", async () => {
		const { tracker, worker } = harness();
		tracker.offer(picture(), 0);
		await settle();
		worker.emit({ op: "ready", gpu: true });
		const job = tracker.process(picture(), 10);
		expect(worker.frames()).toEqual([1]);
		worker.emit({ op: "dropped", id: 1 });
		expect(await job).toEqual({ id: 1, time: 10 });
	});

	test("a failing worker rejects every picture with the tracker's sentence, and closes the ones not sent", async () => {
		const { tracker, worker } = harness();
		const waiting = picture();
		const job = tracker.process(waiting, 0);
		const later = tracker.process(picture(), 33);
		await settle();
		worker.emit({ op: "ready", gpu: true });
		worker.emit({ op: "failed", kind: "other", message: "the model broke" });
		await expect(job).rejects.toThrow("Tracking stopped: the model broke");
		await expect(later).rejects.toThrow("Tracking stopped: the model broke");
		expect(worker.terminated).toBe(true);
		await expect(tracker.process(picture(), 66)).rejects.toThrow(
			"Tracking stopped: the model broke",
		);
		expect(waiting.closed).toBe(false);
	});

	test("closing rejects the pictures still waiting, and closes them", async () => {
		const { tracker } = harness();
		const waiting = picture();
		const job = tracker.process(waiting, 0);
		tracker.close();
		await expect(job).rejects.toThrow("The tracker was closed.");
		expect(waiting.closed).toBe(true);
		const late = picture();
		await expect(tracker.process(late, 0)).rejects.toThrow("The tracker was closed.");
		expect(late.closed).toBe(true);
	});
});
