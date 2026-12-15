import { type LiveLayout, liveLayout, liveProgram } from "$core";
import liveWasm from "$core/live-audio.wasm?url";
import { type LiveAnalysis, LiveInput } from "$runtime";
import liveWorklet from "$runtime/live-worklet?worker&url";

function describe(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

/**
 * The live input that the project's microphone Audio Ins read. It opens the
 * microphone the first time a project has one, and stays open while it does.
 */
export class LiveSession {
	private input?: LiveInput;
	private opening?: Promise<LiveInput>;
	private running = false;
	private generation = 0;

	/** The analysis the frame reads, while the project's Audio Ins run live. */
	get analysis(): LiveAnalysis | undefined {
		return this.running ? this.input?.analysis : undefined;
	}

	/** The worklet's blocks it couldn't process in time, for the editor to show. */
	get dropped(): number {
		return this.input?.dropped ?? 0;
	}

	/**
	 * Follows `project` (its JSON): runs its microphone Audio Ins live, or stops
	 * when it has none. Resolves to why live input can't run, or `null`.
	 */
	async update(project: string): Promise<string | null> {
		const generation = ++this.generation;
		if (!project) {
			await this.stop();
			return null;
		}
		let layout: LiveLayout;
		try {
			layout = liveLayout(project);
		} catch (error) {
			await this.stop();
			return describe(error);
		}
		if (!layout.microphone) {
			await this.stop();
			return null;
		}
		const program = liveProgram(project);
		try {
			const input = await this.open();
			if (generation !== this.generation) return null;
			await input.setProgram(program, layout);
			if (generation !== this.generation) return null;
			this.running = true;
			return null;
		} catch (error) {
			if (generation === this.generation) this.running = false;
			return describe(error);
		}
	}

	async stop(): Promise<void> {
		this.generation++;
		this.running = false;
		const input = this.input;
		this.input = undefined;
		this.opening = undefined;
		await input?.close();
	}

	private open(): Promise<LiveInput> {
		this.opening ??= LiveInput.open({ worklet: liveWorklet, wasm: liveWasm }).then(
			(input) => {
				this.input = input;
				return input;
			},
			(error: unknown) => {
				this.opening = undefined;
				throw error;
			},
		);
		return this.opening;
	}
}
