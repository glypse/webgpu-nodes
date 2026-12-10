import type { ColorSpace, GraphProject } from "$core";
import type { FixtureFrame } from "$core/testing";

import type { Size } from "../renderer";

export type CpuReferenceRequest = {
	project: GraphProject;
	size: Size;
	colorSpace: ColorSpace;
	frame: FixtureFrame;
	/** Pixel x, y, rows top first. */
	pixels: readonly (readonly [number, number])[];
};

/** Canvas RGBA per pixel of the request, in its order. */
export type CpuReferenceReply = { values: Float64Array } | { error: string };

/** What a worker sends once it listens: it loads the core first, and requests sent before then are lost. */
export const WORKER_READY = "ready";

const pool: Promise<Worker>[] = [];

function worker(i: number): Promise<Worker> {
	let found = pool[i];
	if (!found) {
		const created = new Worker(new URL("./cpu-reference.worker.js", import.meta.url), {
			type: "module",
		});
		found = new Promise((resolve, reject) => {
			const settled = new AbortController();
			created.addEventListener(
				"message",
				(event: MessageEvent<unknown>) => {
					if (event.data !== WORKER_READY) return;
					settled.abort();
					resolve(created);
				},
				{ signal: settled.signal },
			);
			created.addEventListener(
				"error",
				(event) => {
					settled.abort();
					reject(new Error(event.message));
				},
				{ signal: settled.signal },
			);
		});
		pool[i] = found;
	}
	return found;
}

function ask(target: Worker, request: CpuReferenceRequest): Promise<Float64Array> {
	return new Promise((resolve, reject) => {
		const settled = new AbortController();
		const { signal } = settled;
		target.addEventListener(
			"message",
			(event: MessageEvent<CpuReferenceReply>) => {
				settled.abort();
				const reply = event.data;
				if ("error" in reply) reject(new Error(reply.error));
				else resolve(reply.values);
			},
			{ signal },
		);
		target.addEventListener(
			"error",
			(event) => {
				settled.abort();
				reject(new Error(event.message));
			},
			{ signal },
		);
		target.postMessage(request);
	});
}

/**
 * The CPU evaluator's canvas colour at each of `pixels`, computed in workers
 * so a slow graph doesn't stall the page, the pixels shared out among them.
 * Each worker takes one request at a time.
 */
export async function cpuReference(request: CpuReferenceRequest): Promise<Float64Array> {
	const { pixels } = request;
	const count = Math.max(1, Math.min(pixels.length, navigator.hardwareConcurrency - 1));
	const chunk = Math.ceil(pixels.length / count);
	const parts = await Promise.all(
		Array.from({ length: count }, (_, i) =>
			worker(i).then((target) =>
				ask(target, { ...request, pixels: pixels.slice(i * chunk, (i + 1) * chunk) }),
			),
		),
	);
	const values = new Float64Array(pixels.length * 4);
	let at = 0;
	for (const part of parts) {
		values.set(part, at);
		at += part.length;
	}
	return values;
}
