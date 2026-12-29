/**
 * The page's side of tracking: starts the worker at the first picture, keeps one frame in flight
 * and tells the host what the results and the state are. Nothing is called after `close`.
 *
 * The worker runs from a `blob:` address made from the script's text, not from its own address.
 * The site is served without headers, so its policy is the page's `<meta>` tag, and a worker from
 * an http address takes no policy at all: MediaPipe's usage metrics would then reach Google. A
 * worker made from a blob address takes the policy of the page that made it, so the script can
 * only reach what the page can. A blob worker can't resolve relative addresses, so the addresses
 * it is given are absolute.
 */
import type { FailureKind, FromWorker, ToWorker, TrackingResult, TrackingSetup } from "./messages";

/** A picture `process` was given, waiting for the worker, or sent and waiting for its answer. */
type Job = {
	readonly id: number;
	readonly picture: VideoFrame;
	readonly time: number;
	readonly resolve: (result: TrackingResult) => void;
	readonly reject: (error: Error) => void;
};

export type TrackerOptions = TrackingSetup & {
	/** Where the worker script is served, e.g. `/tracking/worker.js`, relative to the page. */
	workerUrl: string;
	/** Fetches the script's text. Defaults to `fetch`. */
	loadScript?: (url: string) => Promise<string>;
	/**
	 * Makes the worker from the address of its script: a blob address by default. Defaults to
	 * `new Worker(url)`.
	 */
	createWorker?: (url: string) => Worker;
};

const CLOSED = "The tracker was closed.";

export type TrackerState =
	| { state: "loading" }
	| { state: "running"; gpu: boolean }
	| { state: "failed"; message: string };

const FAILURES: Record<FailureKind, (detail: string) => string> = {
	wasm: () =>
		"The browser refused to run tracking's WebAssembly. The page's policy must allow 'wasm-unsafe-eval' in script-src.",
	file: () =>
		"A tracking file couldn't be loaded. Reload the page; if it stays this way, the site is missing its tracking files.",
	memory: () =>
		"The browser ran out of memory for tracking. Close other tabs, or track with fewer models.",
	other: (detail) => `Tracking stopped: ${detail}`,
};

const NO_WORKER =
	"This page's policy doesn't allow the tracking worker. Its worker-src must allow the site's own files.";
const WORKER_STOPPED =
	"The tracking worker stopped, and tracking ends with it. Reload the page to start it again.";

/** Makes an address absolute against the page, which is what a blob worker needs. */
function absolute(address: string): string {
	const page = (globalThis as { location?: { href: string } }).location;
	return page === undefined ? address : new URL(address, page.href).href;
}

async function fetchScript(url: string): Promise<string> {
	const response = await fetch(url);
	if (!response.ok) throw new Error(`${url} answered HTTP ${String(response.status)}`);
	return response.text();
}

export class Tracker {
	readonly #options: TrackerOptions;
	readonly #onResult: (result: TrackingResult) => void;
	readonly #onState: (state: TrackerState) => void;
	#worker: Worker | undefined;
	/** The blob address the worker runs from, revoked once the worker has spoken. */
	#blob: string | undefined;
	#started = false;
	#ready = false;
	#busy = false;
	#failed = false;
	/** The sentence the tracker failed with, once it has. */
	#failure = "";
	#closed = false;
	#nextId = 1;
	/** `process` jobs given before the worker is ready. */
	#waiting: Job[] = [];
	/** `process` jobs sent to the worker, by id, until it answers each. */
	#sent = new Map<number, Job>();

	constructor(
		options: TrackerOptions,
		onResult: (result: TrackingResult) => void,
		onState: (state: TrackerState) => void,
	) {
		if (!options.hands && !options.body && !options.face) {
			throw new Error("Choose at least one model to track with.");
		}
		this.#options = options;
		this.#onResult = onResult;
		this.#onState = onState;
	}

	/** Takes a picture at `time` (ms). A picture that arrives while a frame is in flight, or before the worker is ready, is closed and dropped. */
	offer(picture: VideoFrame, time: number): void {
		if (this.#closed || this.#failed) {
			picture.close();
			return;
		}
		if (!this.#started) this.#start();
		const worker = this.#worker;
		if (!worker || !this.#ready || this.#busy) {
			picture.close();
			return;
		}
		this.#busy = true;
		const message: ToWorker = { op: "frame", id: this.#nextId++, picture, time };
		worker.postMessage(message, [picture]);
	}

	/**
	 * Tracks `picture` at `time` (ms) and resolves with its result. Every picture gets one, in the
	 * order given: a picture the worker drops (its error handling resets the models) resolves with
	 * no points, as a picture with nobody in it. Rejects with the tracker's sentence when it fails,
	 * and with another when it is closed first. The tracker closes the picture.
	 */
	process(picture: VideoFrame, time: number): Promise<TrackingResult> {
		if (this.#closed) {
			picture.close();
			return Promise.reject(new Error(CLOSED));
		}
		if (this.#failed) {
			picture.close();
			return Promise.reject(new Error(this.#failure));
		}
		if (!this.#started) this.#start();
		return new Promise((resolve, reject) => {
			const job: Job = { id: this.#nextId++, picture, time, resolve, reject };
			if (this.#ready) this.#send(job);
			else this.#waiting.push(job);
		});
	}

	#send(job: Job): void {
		const worker = this.#worker;
		if (!worker) {
			job.picture.close();
			job.reject(new Error(CLOSED));
			return;
		}
		this.#sent.set(job.id, job);
		const message: ToWorker = { op: "frame", id: job.id, picture: job.picture, time: job.time };
		worker.postMessage(message, [job.picture]);
	}

	/** Starts the models again from nothing, as after a seek. */
	reset(): void {
		if (this.#closed || !this.#worker || !this.#ready) return;
		const message: ToWorker = { op: "reset" };
		this.#worker.postMessage(message);
	}

	/** Ends the worker. Nothing is reported after this; pictures still waiting for it are refused. */
	close(): void {
		if (this.#closed) return;
		this.#closed = true;
		const worker = this.#worker;
		this.#worker = undefined;
		this.#revoke();
		this.#refuse(new Error(CLOSED));
		if (worker) {
			const message: ToWorker = { op: "close" };
			worker.postMessage(message);
			worker.terminate();
		}
	}

	#start(): void {
		this.#started = true;
		this.#report({ state: "loading" });
		void this.#load();
	}

	/** Fetches the script and runs it as a worker. Nothing is made once `close` or a failure has come. */
	async #load(): Promise<void> {
		const url = absolute(this.#options.workerUrl);
		let script: string;
		try {
			script = await (this.#options.loadScript ?? fetchScript)(url);
		} catch {
			this.#fail(FAILURES.file(url));
			return;
		}
		if (this.#closed || this.#failed) return;
		const blob = URL.createObjectURL(new Blob([script], { type: "text/javascript" }));
		this.#blob = blob;
		let worker: Worker;
		try {
			worker = this.#options.createWorker
				? this.#options.createWorker(blob)
				: new Worker(blob);
		} catch {
			this.#fail(NO_WORKER);
			return;
		}
		worker.addEventListener("message", (event: MessageEvent<FromWorker>) => {
			this.#revoke();
			this.#receive(event.data);
		});
		worker.addEventListener("error", () => {
			this.#fail(WORKER_STOPPED);
		});
		this.#worker = worker;
		const { hands, body, face, quality, people, gpu } = this.#options;
		const init: ToWorker = {
			op: "init",
			base: absolute(this.#options.base),
			hands,
			body,
			face,
			quality,
			people,
			gpu,
		};
		worker.postMessage(init);
	}

	#revoke(): void {
		if (this.#blob === undefined) return;
		URL.revokeObjectURL(this.#blob);
		this.#blob = undefined;
	}

	#receive(message: FromWorker): void {
		if (this.#closed) return;
		switch (message.op) {
			case "ready":
				this.#ready = true;
				this.#report({ state: "running", gpu: message.gpu });
				for (const job of this.#waiting.splice(0)) this.#send(job);
				return;
			case "failed":
				this.#fail(FAILURES[message.kind](message.message));
				return;
			case "result": {
				const job = this.#sent.get(message.id);
				if (job) {
					this.#sent.delete(message.id);
					job.resolve({
						id: message.id,
						time: message.time,
						hands: message.hands,
						body: message.body,
						face: message.face,
					});
					return;
				}
				this.#busy = false;
				this.#onResult({
					id: message.id,
					time: message.time,
					hands: message.hands,
					body: message.body,
					face: message.face,
				});
				return;
			}
			case "dropped": {
				const job = this.#sent.get(message.id);
				if (job) {
					this.#sent.delete(message.id);
					job.resolve({ id: job.id, time: job.time });
					return;
				}
				this.#busy = false;
				return;
			}
			case "closed":
				return;
		}
	}

	#fail(message: string): void {
		if (this.#closed || this.#failed) return;
		this.#failed = true;
		this.#failure = message;
		const worker = this.#worker;
		this.#worker = undefined;
		worker?.terminate();
		this.#revoke();
		this.#refuse(new Error(message));
		this.#report({ state: "failed", message });
	}

	/** Rejects every picture still waiting for the worker, or sent to it, and closes the pictures not sent. */
	#refuse(error: Error): void {
		for (const job of this.#waiting.splice(0)) {
			job.picture.close();
			job.reject(error);
		}
		for (const job of this.#sent.values()) job.reject(error);
		this.#sent.clear();
	}

	#report(state: TrackerState): void {
		if (this.#closed) return;
		this.#onState(state);
	}
}
