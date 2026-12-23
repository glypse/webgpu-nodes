import { type BlockTrack, trackFromBytes } from "$core";
import type { BlockSource } from "$runtime";

import {
	ANALYSIS_WORKER_READY,
	type AnalysisFile,
	type AnalysisReply,
	type AnalysisRequest,
} from "./analysis-protocol";

/** How long edits settle before the project is analysed again. */
const SETTLE_MS = 250;

/** An audio file the project holds, as the editor has it. */
export type AudioSource = { id: string; mime: string; file: Blob };

/**
 * The block analysis of the project's audio files, made in a worker and read by
 * the frames drawn. Values are those of the sample heard: while audio plays,
 * `latency` (the output's delay) is taken off the project time they're read at.
 */
export class AudioAnalysis implements BlockSource {
	/** Seconds between a sample leaving the page's audio and being heard. */
	latency = 0;

	private track: BlockTrack | undefined;
	private worker: Worker | undefined;
	private ready: Promise<Worker> | undefined;
	private generation = 0;
	private timer: ReturnType<typeof setTimeout> | undefined;
	private pending: { project: () => string; sources: AudioSource[] } | undefined;

	/**
	 * Analyse the project with `sources`' files, once edits settle. Nothing is
	 * analysed without audio, and `project` (giving its JSON) isn't called; an
	 * analysis still running is superseded.
	 */
	update(project: () => string, sources: readonly AudioSource[]) {
		this.pending = { project, sources: [...sources] };
		clearTimeout(this.timer);
		this.timer = setTimeout(() => void this.run(), SETTLE_MS);
	}

	hold(node: string, time: number, delta: number): number {
		const value = this.track?.hold(node, time - this.latency, delta);
		return value === undefined || Number.isNaN(value) ? 0 : value;
	}

	arrayAt(node: string, handle: string, time: number): Float32Array | undefined {
		return this.track?.arrayAt(node, handle, time - this.latency);
	}

	destroy() {
		clearTimeout(this.timer);
		this.worker?.terminate();
		this.worker = undefined;
		this.ready = undefined;
		this.track?.free();
		this.track = undefined;
	}

	private async run() {
		const request = this.pending;
		this.pending = undefined;
		if (!request) return;
		const id = ++this.generation;
		if (request.sources.length === 0) {
			this.track?.free();
			this.track = undefined;
			return;
		}
		try {
			const files: AnalysisFile[] = [];
			for (const source of request.sources) {
				const bytes = new Uint8Array(await source.file.arrayBuffer());
				files.push({ id: source.id, mime: source.mime, bytes });
			}
			if (id !== this.generation) return;
			const reply = await this.ask({ id, project: request.project(), files });
			if (id !== this.generation) return;
			if ("error" in reply) throw new Error(reply.error);
			this.track?.free();
			this.track = trackFromBytes(reply.bytes);
		} catch (error) {
			console.error("[audio] analysis failed", error);
			this.track?.free();
			this.track = undefined;
		}
	}

	private ask(request: AnalysisRequest): Promise<AnalysisReply> {
		return this.workerReady().then(
			(worker) =>
				new Promise<AnalysisReply>((resolve) => {
					const listen = (event: MessageEvent<AnalysisReply>) => {
						if (event.data.id !== request.id) return;
						worker.removeEventListener("message", listen);
						resolve(event.data);
					};
					worker.addEventListener("message", listen);
					const transfer = request.files.map((file) => file.bytes.buffer);
					worker.postMessage(request, transfer);
				}),
		);
	}

	private workerReady(): Promise<Worker> {
		if (this.ready) return this.ready;
		const created = new Worker(new URL("./analysis.worker.js", import.meta.url), {
			type: "module",
		});
		this.worker = created;
		this.ready = new Promise((resolve) => {
			const listen = (event: MessageEvent<unknown>) => {
				if (event.data !== ANALYSIS_WORKER_READY) return;
				created.removeEventListener("message", listen);
				resolve(created);
			};
			created.addEventListener("message", listen);
		});
		return this.ready;
	}
}
