import type { LiveLayout } from "$core";

import { LiveAnalysis } from "./live-analysis";
import { LIVE_PROCESSOR, type WorkletReply, type WorkletRequest } from "./live-messages";
import { createRing, HEADER_BLOCKS, HEADER_DROPPED, type Ring } from "./ring";

/** The block rate the core analyses at. The context runs at it, so a block is 128 samples as offline. */
const CONTEXT_RATE = 48_000;

/** The node a live input's source connects to. A test passes its own, in place of the microphone. */
export type LiveSource = (context: AudioContext) => AudioNode;

export type LiveInputOptions = {
	/** The worklet module, built from `live-worklet.ts`. */
	worklet: string | URL;
	/** The live program's wasm module (`live-audio.wasm`). */
	wasm: string | URL;
	/** Where the samples come from. Defaults to the microphone, which the browser asks permission for. */
	source?: LiveSource;
};

/** Why live input can't run in this page, or undefined when it can. */
export function liveUnavailableReason(): string | undefined {
	if (!globalThis.crossOriginIsolated) {
		return "This page isn't cross-origin isolated, and its service worker couldn't isolate it (private windows may refuse service workers).";
	}
	if (typeof AudioWorkletNode === "undefined") return "This browser has no AudioWorklet.";
	// Undefined outside secure contexts, which the DOM types don't say.
	const devices = (navigator as Partial<Navigator>).mediaDevices;
	if (!devices?.getUserMedia) return "This browser can't open a microphone.";
	return undefined;
}

/**
 * A live audio input: the microphone (or a test's source) run through the live
 * program in an AudioWorklet, its blocks written to a ring that `analysis` reads.
 */
export class LiveInput {
	readonly analysis = new LiveAnalysis();

	private ring?: Ring;
	private resumeListener?: () => void;
	private loading: Promise<void> = Promise.resolve();
	private nextId = 1;
	private waiting = new Map<number, { resolve: () => void; reject: (error: Error) => void }>();

	private constructor(
		private readonly context: AudioContext,
		private readonly node: AudioWorkletNode,
		private readonly source: AudioNode,
		private readonly stream: MediaStream | undefined,
	) {
		node.port.onmessage = (event: MessageEvent<WorkletReply>) => {
			this.settle(event.data);
		};
	}

	static async open(options: LiveInputOptions): Promise<LiveInput> {
		const reason = liveUnavailableReason();
		if (reason) throw new Error(reason);
		const context = new AudioContext({ sampleRate: CONTEXT_RATE });
		if (context.sampleRate !== CONTEXT_RATE) {
			void context.close();
			throw new Error(
				`Live input needs a ${String(CONTEXT_RATE)} Hz audio context, and this one runs at ${String(context.sampleRate)} Hz.`,
			);
		}
		try {
			await context.audioWorklet.addModule(options.worklet);
			const node = new AudioWorkletNode(context, LIVE_PROCESSOR, {
				numberOfInputs: 1,
				numberOfOutputs: 1,
				outputChannelCount: [1],
			});
			let source: AudioNode;
			let stream: MediaStream | undefined;
			if (options.source) {
				source = options.source(context);
			} else {
				stream = await openMicrophone();
				source = context.createMediaStreamSource(stream);
			}
			const live = new LiveInput(context, node, source, stream);
			const bytes = await fetch(options.wasm).then((response) => response.arrayBuffer());
			await live.request((id) => ({ type: "module", id, bytes }));
			source.connect(node);
			const silence = context.createGain();
			silence.gain.value = 0;
			node.connect(silence).connect(context.destination);
			live.resumeOnGesture();
			return live;
		} catch (error) {
			void context.close();
			throw error;
		}
	}

	/** Runs `program` (a serialised `LiveProgram`) from now on, with the layout it was lowered to. */
	setProgram(program: Uint8Array, layout: LiveLayout): Promise<void> {
		const next = this.loading.then(async () => {
			if (this.ring?.slotLength !== layout.slot_len) {
				this.ring = createRing(layout.slot_len);
			}
			const ring = this.ring;
			await this.request((id) => ({ type: "program", id, bytes: program, ring }));
			this.analysis.reset(layout, ring);
		});
		this.loading = next.catch(() => undefined);
		return next;
	}

	/** Whether the context runs, so the worklet is processing blocks. It waits for a press on the page first. */
	get running(): boolean {
		return this.context.state === "running";
	}

	/** Blocks the worklet has written since the current program's ring began. */
	get blocks(): number {
		return this.ring ? Atomics.load(new Int32Array(this.ring.header), HEADER_BLOCKS) : 0;
	}

	/** Blocks the worklet couldn't process because it wasn't run in time. */
	get dropped(): number {
		return this.ring ? Atomics.load(new Int32Array(this.ring.header), HEADER_DROPPED) : 0;
	}

	/**
	 * A context made without a user gesture stays suspended, and its promise from
	 * `resume` doesn't settle, so the input starts on the next press in the page.
	 */
	private resumeOnGesture() {
		const resume = () => {
			void this.context.resume();
		};
		this.resumeListener = resume;
		void this.context.resume();
		window.addEventListener("pointerdown", resume, { capture: true });
		window.addEventListener("keydown", resume, { capture: true });
	}

	async close(): Promise<void> {
		if (this.resumeListener) {
			window.removeEventListener("pointerdown", this.resumeListener, { capture: true });
			window.removeEventListener("keydown", this.resumeListener, { capture: true });
		}
		this.node.port.onmessage = null;
		this.source.disconnect();
		this.node.disconnect();
		this.stream?.getTracks().forEach((track) => {
			track.stop();
		});
		await this.context.close();
	}

	private request(make: (id: number) => WorkletRequest): Promise<void> {
		const id = this.nextId++;
		return new Promise<void>((resolve, reject) => {
			this.waiting.set(id, { resolve, reject });
			this.node.port.postMessage(make(id));
		});
	}

	private settle(reply: WorkletReply) {
		const waiting = this.waiting.get(reply.id);
		if (!waiting) return;
		this.waiting.delete(reply.id);
		if (reply.type === "error") waiting.reject(new Error(reply.message));
		else waiting.resolve();
	}
}

async function openMicrophone(): Promise<MediaStream> {
	try {
		return await navigator.mediaDevices.getUserMedia({
			audio: {
				channelCount: 1,
				echoCancellation: false,
				noiseSuppression: false,
				autoGainControl: false,
			},
		});
	} catch {
		throw new Error(
			"The microphone isn't available: permission was denied, or no device is connected.",
		);
	}
}
