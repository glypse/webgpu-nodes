/**
 * Plays the project's audio files through the page's audio output, started,
 * stopped and moved with the project clock. Files are decoded once per file.
 */
export class AudioPlayback {
	private context: AudioContext | undefined;
	private buffers = new WeakMap<Blob, Promise<AudioBuffer>>();
	private sources: AudioBufferSourceNode[] = [];
	private generation = 0;

	/** Seconds the output delays sound by, once the output exists. */
	get latency(): number {
		const context = this.context;
		return context ? context.outputLatency + context.baseLatency : 0;
	}

	/**
	 * Play `files` from project time `time` while `playing`, else stop them. Each
	 * call restarts playback, so a seek or a pause is followed by the next call.
	 */
	async sync(time: number, playing: boolean, files: readonly Blob[]) {
		const generation = ++this.generation;
		this.stop();
		if (!playing || files.length === 0) return;
		const context = (this.context ??= new AudioContext());
		await context.resume();
		const buffers = await Promise.all(files.map((file) => this.bufferOf(context, file)));
		if (generation !== this.generation) return;
		const at = context.currentTime;
		for (const buffer of buffers) {
			const source = context.createBufferSource();
			source.buffer = buffer;
			// Web Audio connect and start, not model commands.
			// eslint-disable-next-line no-restricted-syntax
			source.connect(context.destination);
			source.start(at, time);
			this.sources = [...this.sources, source];
		}
	}

	destroy() {
		this.generation++;
		this.stop();
		void this.context?.close();
		this.context = undefined;
	}

	private stop() {
		for (const source of this.sources) {
			source.stop();
			source.disconnect();
		}
		this.sources = [];
	}

	private bufferOf(context: AudioContext, file: Blob): Promise<AudioBuffer> {
		let buffer = this.buffers.get(file);
		if (!buffer) {
			buffer = file.arrayBuffer().then((data) => context.decodeAudioData(data));
			this.buffers.set(file, buffer);
		}
		return buffer;
	}
}
