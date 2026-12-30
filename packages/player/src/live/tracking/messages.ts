/**
 * The messages between the tracking client (`tracker.ts`) and its worker (`worker.ts`). The worker
 * is a classic script, so these types are shared by source, not by import at run time.
 */
import type { BodyQuality, TrackingModel } from "./files";

/**
 * The address of each file the tracking loads: the worker script, MediaPipe's loader and binary,
 * and each model. A bundler renames files, so each is given on its own (`trackingUrls` in
 * `files.ts` makes them from a folder).
 */
export type TrackingUrls = {
	worker: string;
	loader: string;
	binary: string;
	hands?: string;
	body?: Partial<Record<BodyQuality, string>>;
	face?: string;
};

/** What the worker is asked to run: the models that are on, and how. */
export type TrackingSetup = {
	urls: TrackingUrls;
	hands: boolean;
	body: boolean;
	face: boolean;
	quality: BodyQuality;
	/** The most people, hands or faces the models look for in a picture. */
	people: number;
	/** Whether to try the graphics card first; the processor is the fallback. */
	gpu: boolean;
};

export type ToWorker =
	| ({ op: "init" } & TrackingSetup)
	| { op: "frame"; id: number; picture: VideoFrame; time: number }
	| { op: "reset" }
	| { op: "close" };

/** Per hand: 21 points of x, y, z; the world points of x, y, z; the handedness as is-right and score. */
export type HandsResult = {
	count: number;
	landmarks: Float32Array;
	world: Float32Array;
	handedness: Float32Array;
};

/** Per body: 33 points of x, y, z and visibility; the world points of x, y, z. */
export type BodyResult = { count: number; landmarks: Float32Array; world: Float32Array };

/** Per face: 478 points of x, y, z; the 52 expression scores. */
export type FaceResult = { count: number; landmarks: Float32Array; expressions: Float32Array };

export type TrackingResult = {
	id: number;
	time: number;
	hands?: HandsResult;
	body?: BodyResult;
	face?: FaceResult;
};

/** What went wrong, for the client to say in a sentence a person can read. */
export type FailureKind = "wasm" | "file" | "memory" | "other";

export type FromWorker =
	| { op: "ready"; gpu: boolean }
	| { op: "failed"; model?: TrackingModel; kind: FailureKind; message: string }
	| ({ op: "result" } & TrackingResult)
	| { op: "dropped"; id: number }
	| { op: "closed" };
