/**
 * The tracking worker: MediaPipe's tasks for the models that are on, run in turn on each frame.
 * Built as a classic script with the vision bundle inside (`packages/player/scripts/tracking-files.ts`), so one
 * worker holds every task: a module worker can't create a second task in one loader.
 *
 * A frame is always closed here, whatever happens. Timestamps handed to a task only go up.
 */
// First, and apart, so that it wraps the scope before the vision bundle runs.
import "./guard";

import {
	FaceLandmarker,
	HandLandmarker,
	PoseLandmarker,
	type WasmFileset,
} from "@mediapipe/tasks-vision";

import { modelAddress, type TrackingModel, trackingModels } from "./files";
import { allowWorkerFiles } from "./guard";
import type { FailureKind, FromWorker, ToWorker, TrackingResult, TrackingSetup } from "./messages";

/** The worker's global scope, typed by hand: this package's DOM types don't include the worker's. */
type Scope = {
	postMessage(message: FromWorker, transfer: Transferable[]): void;
	addEventListener(type: "message", listener: (event: MessageEvent<ToWorker>) => void): void;
	close(): void;
};
const scope = self as unknown as Scope;

/** What one model gives for a frame: the arrays it fills, which are transferred back. */
type Output = Pick<TrackingResult, "hands" | "body" | "face">;

/** One task, with what the worker needs of it. */
type Run = {
	model: TrackingModel;
	detect(picture: VideoFrame, timestamp: number): Output;
	/** Sets the task's options again: the one way to clear a graph that a throw left broken. */
	reset(): Promise<void>;
	close(): void;
};

/** The library's console lines that say nothing is wrong. */
const QUIET = [/Graph successfully started running/, /Created TensorFlow Lite XNNPACK delegate/];
for (const level of ["log", "info", "warn", "error"] as const) {
	const original = console[level].bind(console);
	console[level] = (...args: unknown[]) => {
		const text = args.map(String).join(" ");
		if (QUIET.some((pattern) => pattern.test(text))) return;
		original(...args);
	};
}

/** Consecutive frames that threw before the tracking is given up. */
const MAX_ERRORS = 3;

/** Points as the library gives them: `visibility` only for a body. */
type Point = { x: number; y: number; z: number; visibility?: number };

/** Flat numbers, `stride` to a point: x, y, z, and visibility when `stride` is 4. */
function packPoints(people: readonly (readonly Point[])[], stride: 3 | 4): Float32Array {
	const count = people.reduce((sum, person) => sum + person.length, 0);
	const out = new Float32Array(count * stride);
	let at = 0;
	for (const person of people) {
		for (const point of person) {
			out[at++] = point.x;
			out[at++] = point.y;
			out[at++] = point.z;
			if (stride === 4) out[at++] = point.visibility ?? 0;
		}
	}
	return out;
}

/** Per hand: is it the right hand, and the score of the handedness. */
function packHandedness(hands: readonly { categoryName: string; score: number }[][]): Float32Array {
	const out = new Float32Array(hands.length * 2);
	hands.forEach((categories, i) => {
		const first = categories[0];
		out[i * 2] = first?.categoryName === "Right" ? 1 : 0;
		out[i * 2 + 1] = first?.score ?? 0;
	});
	return out;
}

/** The task's options: its own reset, which a throw needs twice (the first call throws the old error). */
async function resetTask(task: { setOptions(options: { runningMode: "VIDEO" }): Promise<void> }) {
	for (let i = 0; i < 2; i++) {
		await task.setOptions({ runningMode: "VIDEO" }).catch(() => undefined);
	}
}

function classify(error: unknown): FailureKind {
	const text = error instanceof Error ? `${error.name}: ${error.message}` : String(error);
	if (/out of memory|cannot enlarge memory|allocation failed/i.test(text)) return "memory";
	if (/WebAssembly|CompileError|LinkError/.test(text)) return "wasm";
	if (/fetch|404|NetworkError|importScripts|Unable to load|not found/i.test(text)) return "file";
	return "other";
}

function messageOf(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

let runs: Run[] = [];
let lastTimestamp = -1;
let errors = 0;
let dead = false;

/** Every message is handled after the one before it: no frame runs while a reset is in progress. */
let queue: Promise<void> = Promise.resolve();
function serial(job: () => unknown): void {
	queue = queue
		.then(async () => {
			await job();
		})
		.catch(() => undefined);
}

function post(message: FromWorker, transfer: Transferable[] = []): void {
	scope.postMessage(message, transfer);
}

async function createRun(model: TrackingModel, setup: TrackingSetup, gpu: boolean): Promise<Run> {
	const fileset: WasmFileset = {
		wasmLoaderPath: setup.urls.loader,
		wasmBinaryPath: setup.urls.binary,
	};
	const modelAssetPath = modelAddress(setup.urls, model);
	if (modelAssetPath === undefined) throw new Error(`the ${model} model has no address`);
	const baseOptions = { modelAssetPath, delegate: gpu ? ("GPU" as const) : ("CPU" as const) };

	if (model === "hands") {
		const task = await HandLandmarker.createFromOptions(fileset, {
			baseOptions,
			runningMode: "VIDEO",
			// Each person has two hands.
			numHands: setup.people * 2,
		});
		return {
			model,
			detect(picture, timestamp) {
				const r = task.detectForVideo(picture, timestamp);
				const landmarks = packPoints(r.landmarks, 3);
				const world = packPoints(r.worldLandmarks, 3);
				return {
					hands: {
						count: r.landmarks.length,
						landmarks,
						world,
						handedness: packHandedness(r.handedness),
					},
				};
			},
			reset: () => resetTask(task),
			close: () => {
				task.close();
			},
		};
	}
	if (model === "face") {
		const task = await FaceLandmarker.createFromOptions(fileset, {
			baseOptions,
			runningMode: "VIDEO",
			numFaces: setup.people,
			outputFaceBlendshapes: true,
		});
		return {
			model,
			detect(picture, timestamp) {
				const r = task.detectForVideo(picture, timestamp);
				const count = r.faceLandmarks.length;
				const expressions = new Float32Array(count * 52);
				r.faceBlendshapes.forEach((shapes, i) => {
					shapes.categories.slice(0, 52).forEach((category, k) => {
						expressions[i * 52 + k] = category.score;
					});
				});
				return {
					face: {
						count,
						landmarks: packPoints(r.faceLandmarks, 3),
						expressions,
					},
				};
			},
			reset: () => resetTask(task),
			close: () => {
				task.close();
			},
		};
	}
	const task = await PoseLandmarker.createFromOptions(fileset, {
		baseOptions,
		runningMode: "VIDEO",
		numPoses: setup.people,
	});
	return {
		model,
		detect(picture, timestamp) {
			const r = task.detectForVideo(picture, timestamp);
			return {
				body: {
					count: r.landmarks.length,
					landmarks: packPoints(r.landmarks, 4),
					world: packPoints(r.worldLandmarks, 3),
				},
			};
		},
		reset: () => resetTask(task),
		close: () => {
			task.close();
		},
	};
}

/** Every task of the setup, or the model that failed to be made, with what it threw. */
async function createAll(
	setup: TrackingSetup,
	gpu: boolean,
): Promise<{ runs: Run[] } | { model: TrackingModel; error: unknown }> {
	const made: Run[] = [];
	let model: TrackingModel | undefined;
	try {
		for (const next of trackingModels(setup)) {
			model = next;
			made.push(await createRun(next, setup, gpu));
		}
		return { runs: made };
	} catch (error) {
		for (const run of made) run.close();
		return { model: model ?? "hands", error };
	}
}

async function init(setup: TrackingSetup): Promise<void> {
	const models = trackingModels(setup);
	// The guard lets through the runtime's files and the models that are on, and nothing else.
	allowWorkerFiles([
		setup.urls.loader,
		setup.urls.binary,
		...models.flatMap((model) => modelAddress(setup.urls, model) ?? []),
	]);
	if (models.length === 0) {
		post({
			op: "failed",
			kind: "other",
			message: "No model is on, so there is nothing to track.",
		});
		return;
	}
	// The graphics card first when asked for it; the processor when that fails.
	const attempts = setup.gpu ? [true, false] : [false];
	let last: { model: TrackingModel; error: unknown } | undefined;
	for (const gpu of attempts) {
		const made = await createAll(setup, gpu);
		if ("runs" in made) {
			runs = made.runs;
			lastTimestamp = -1;
			errors = 0;
			post({ op: "ready", gpu });
			return;
		}
		last = made;
	}
	const failed = last ?? { model: models[0] ?? "hands", error: "no model" };
	post({
		op: "failed",
		model: failed.model,
		kind: classify(failed.error),
		message: messageOf(failed.error),
	});
	dead = true;
}

function transfersOf(output: Output): Transferable[] {
	const out: Transferable[] = [];
	for (const part of [output.hands, output.body, output.face]) {
		if (!part) continue;
		for (const value of Object.values(part)) {
			if (value instanceof Float32Array) out.push(value.buffer);
		}
	}
	return out;
}

async function frame(message: Extract<ToWorker, { op: "frame" }>): Promise<void> {
	const { id, picture, time } = message;
	try {
		if (dead || runs.length === 0) {
			post({ op: "dropped", id });
			return;
		}
		// The library needs timestamps that go up: a frame behind the last is given the next one.
		const timestamp = Math.max(Math.round(time), lastTimestamp + 1);
		lastTimestamp = timestamp;
		const output: Output = {};
		for (const run of runs) Object.assign(output, run.detect(picture, timestamp));
		errors = 0;
		post({ op: "result", id, time, ...output }, transfersOf(output));
	} catch (error) {
		errors++;
		for (const run of runs) await run.reset();
		if (errors >= MAX_ERRORS) {
			dead = true;
			post({ op: "failed", kind: classify(error), message: messageOf(error) });
		} else {
			post({ op: "dropped", id });
		}
	} finally {
		picture.close();
	}
}

async function resetAll(): Promise<void> {
	errors = 0;
	lastTimestamp = -1;
	for (const run of runs) await run.reset();
}

function closeAll(): void {
	for (const run of runs) run.close();
	runs = [];
	dead = true;
}

scope.addEventListener("message", (event) => {
	const message = event.data;
	switch (message.op) {
		case "init": {
			serial(() => init(message));
			return;
		}
		case "frame":
			serial(() => frame(message));
			return;
		case "reset":
			serial(resetAll);
			return;
		case "close":
			serial(() => {
				closeAll();
				post({ op: "closed" });
				scope.close();
			});
	}
});
