/**
 * The page's side of tracking: starts the worker at the first picture, keeps one frame in flight
 * and tells the host what the results and the state are. Nothing is called after `close`.
 *
 * The worker runs from a `blob:` address made from the script's text, not from its own address.
 * The site is served without headers, so its policy is the page's `<meta>` tag, and a worker from
 * an http address takes no policy at all: MediaPipe's usage metrics would then reach Google. A
 * worker made from a blob address takes the policy of the page that made it, so the script can
 * only reach what the page can. A blob worker can't resolve relative addresses, so the addresses
 * it is given are absolute. A page whose policy refuses blob workers reports the refusal as an error
 * before the worker is ready: the script's own address is tried then, on the page's origin only.
 */
import { modelAddress, trackingModels } from "./files";
import type {
	FailureKind,
	FromWorker,
	ToWorker,
	TrackingResult,
	TrackingSetup,
	TrackingUrls,
} from "./messages";

/** A picture `process` was given, waiting for the worker, or sent and waiting for its answer. */
type Job = {
	readonly id: number;
	readonly picture: VideoFrame;
	readonly time: number;
	readonly resolve: (result: TrackingResult) => void;
	readonly reject: (error: Error) => void;
};

export type TrackerOptions = TrackingSetup & {
	/** Fetches the script's text. Defaults to `fetch`. */
	loadScript?: (url: string) => Promise<string>;
	/**
	 * Makes the worker from the address of its script: a blob address by default. Defaults to
	 * `new Worker(url)`.
	 */
	createWorker?: (url: string) => Worker;
};

const CLOSED = "The tracker was closed.";

/**
 * What stopped tracking, for a host to name: the browser's WebAssembly (`wasm`), the worker
 * (`worker`: the page's policy refused it, or it stopped), the tracking files (`files`), the points
 * a file's points come from (`points`), the browser's memory (`memory`), or anything else.
 */
export type TrackingFault = "wasm" | "worker" | "files" | "points" | "memory" | "other";

export type TrackerState =
	| { state: "loading" }
	| { state: "running"; gpu: boolean }
	| { state: "failed"; message: string; fault: TrackingFault };

const FAILURES: Record<FailureKind, (detail: string) => string> = {
	wasm: () =>
		"The browser refused to run tracking's WebAssembly. The page's policy must allow 'wasm-unsafe-eval' in script-src.",
	file: () =>
		"A tracking file couldn't be loaded: it is missing at its address, or that server doesn't let this page read it. Reload the page to try again.",
	memory: () =>
		"The browser ran out of memory for tracking. Close other tabs, or track with fewer models.",
	other: (detail) => `Tracking stopped: ${detail}`,
};

/** Whether an address is on the page's origin: a worker from it can be started where the page is. */
function sameOrigin(address: string): boolean {
	const page = (globalThis as { location?: { href: string } }).location;
	return page !== undefined && new URL(address, page.href).origin === new URL(page.href).origin;
}

/** The fault each failure the worker reports is. */
const FAULTS: Record<FailureKind, TrackingFault> = {
	wasm: "wasm",
	file: "files",
	memory: "memory",
	other: "other",
};

const NO_WORKER =
	"This page's policy doesn't allow the tracking worker. Its worker-src (or script-src) must allow blob:, which is how the worker is started.";
const WORKER_STOPPED =
	"The tracking worker stopped, and tracking ends with it. Reload the page to start it again.";

/** Makes an address absolute against the page, which is what a blob worker needs. */
function absolute(address: string): string {
	const page = (globalThis as { location?: { href: string } }).location;
	return page === undefined ? address : new URL(address, page.href).href;
}

/** Every address of the tracking files, absolute. */
function absoluteUrls(urls: TrackingUrls): TrackingUrls {
	return {
		worker: absolute(urls.worker),
		loader: absolute(urls.loader),
		binary: absolute(urls.binary),
		hands: urls.hands === undefined ? undefined : absolute(urls.hands),
		body:
			urls.body === undefined
				? undefined
				: {
						lite: urls.body.lite === undefined ? undefined : absolute(urls.body.lite),
						full: urls.body.full === undefined ? undefined : absolute(urls.body.full),
						heavy:
							urls.body.heavy === undefined ? undefined : absolute(urls.body.heavy),
					},
		face: urls.face === undefined ? undefined : absolute(urls.face),
	};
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
		for (const model of trackingModels(options)) {
			if (modelAddress(options.urls, model) === undefined) {
				throw new Error(`The ${model} model is on, but its tracking address is missing.`);
			}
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
		const url = absolute(this.#options.urls.worker);
		let script: string;
		try {
			script = await (this.#options.loadScript ?? fetchScript)(url);
		} catch {
			this.#fail(FAILURES.file(url), "files");
			return;
		}
		if (this.#closed || this.#failed) return;
		this.#blob = URL.createObjectURL(new Blob([script], { type: "text/javascript" }));
		this.#run(this.#blob, sameOrigin(url));
	}

	/**
	 * Starts the worker from `address` and sends it its setup. A worker that errors before it is
	 * ready was refused by the page's policy, which doesn't allow a blob worker (Chrome reports the
	 * refusal as an error event; a browser may also throw). When the script's own address is the
	 * page's origin, the worker is started from it instead, once: the worker's guard applies to
	 * either, and a worker from the own address takes no policy. Another origin has no fallback.
	 */
	#run(address: string, fallback: boolean): void {
		const refused = () => {
			this.#worker = undefined;
			this.#revoke();
			if (fallback) this.#run(absolute(this.#options.urls.worker), false);
			else this.#fail(NO_WORKER, "worker");
		};
		let worker: Worker;
		try {
			worker = this.#options.createWorker
				? this.#options.createWorker(address)
				: new Worker(address);
		} catch {
			refused();
			return;
		}
		worker.addEventListener("message", (event: MessageEvent<FromWorker>) => {
			this.#revoke();
			this.#receive(event.data);
		});
		worker.addEventListener("error", () => {
			if (this.#closed || this.#failed || this.#worker !== worker) return;
			if (this.#ready) {
				this.#fail(WORKER_STOPPED, "worker");
				return;
			}
			worker.terminate();
			refused();
		});
		this.#worker = worker;
		const { hands, body, face, quality, people, gpu } = this.#options;
		const init: ToWorker = {
			op: "init",
			urls: absoluteUrls(this.#options.urls),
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
				this.#fail(FAILURES[message.kind](message.message), FAULTS[message.kind]);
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

	#fail(message: string, fault: TrackingFault): void {
		if (this.#closed || this.#failed) return;
		this.#failed = true;
		this.#failure = message;
		const worker = this.#worker;
		this.#worker = undefined;
		worker?.terminate();
		this.#revoke();
		this.#refuse(new Error(message));
		this.#report({ state: "failed", message, fault });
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
