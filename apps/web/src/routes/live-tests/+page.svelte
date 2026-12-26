<script lang="ts">
	import { analyseAudio, liveLayout, liveProgram, newAudioSet, wavClip } from "$core";
	import liveWasm from "$core/live-audio.wasm?url";
	import { LiveInput, liveUnavailableReason } from "$runtime";
	import liveWorklet from "$runtime/live-worklet?worker&url";
	import { onMount } from "svelte";

	const SAMPLE_RATE = 48_000;
	const BLOCK = 128;
	/** Keeps a block's end on its own side of float rounding. */
	const NUDGE = 1e-7;
	/** The browser decodes the WAV's integer samples its own way, so its values differ from the core's in the last digits. */
	const TOLERANCE = 1e-3;

	type Result =
		| { state: "unavailable"; reason: string }
		| { state: "error"; message: string }
		| {
				state: "done";
				seconds: number;
				/** Snapshots taken while the input ran. */
				snapshots: number;
				/** Non-silent snapshots that agree with the fixture's block at the best lag. */
				matched: number;
				/** The lag, in blocks, behind the fixture's first block that fits best. */
				offsets: Record<string, number>;
				blocksWritten: number;
				expectedBlocks: number;
				dropped: number;
				overruns: number;
				/** The largest difference from the fixture at that lag. */
				worst: number;
		  };

	let result = $state<Result | undefined>(undefined);

	const projectText = import.meta.glob<string>(
		"../../../../../fixtures/gpu/audio-level-spectrum/project.json",
		{ query: "?raw", import: "default", eager: true },
	);
	const wavUrl = import.meta.glob<string>(
		"../../../../../fixtures/gpu/audio-level-spectrum/assets/audio/two-tones.wav",
		{ query: "?url", import: "default", eager: true },
	);

	/** The project with its Audio In reading the microphone; the live input stands in for it in the test. */
	function microphoneProject(text: string): string {
		const project = JSON.parse(text) as {
			definitions: { __root__: { nodes: { id: string; data: Record<string, unknown> }[] } };
		};
		for (const node of project.definitions.__root__.nodes) {
			if (node.id !== "a") continue;
			const settings = (node.data.settings ?? {}) as Record<string, string>;
			node.data.settings = { ...settings, source: "microphone" };
		}
		return JSON.stringify(project);
	}

	/** Runs the fixture through the live path. With `soak` seconds, it loops for that long and only counts. */
	async function run(soak: number) {
		const reason = liveUnavailableReason();
		if (reason) {
			result = { state: "unavailable", reason };
			return;
		}
		const fileProject = Object.values(projectText)[0] ?? "";
		const response = await fetch(Object.values(wavUrl)[0] ?? "");
		const bytes = new Uint8Array(await response.arrayBuffer());
		const set = newAudioSet();
		set.add("two-tones", wavClip(bytes));
		const track = analyseAudio(fileProject, set);
		const liveJson = microphoneProject(fileProject);
		const layout = liveLayout(liveJson);
		const program = liveProgram(liveJson);

		const decoded = await new OfflineAudioContext(1, 1, SAMPLE_RATE).decodeAudioData(
			bytes.slice().buffer,
		);
		const fixtureBlocks = Math.ceil(decoded.length / BLOCK);
		let player: AudioBufferSourceNode | undefined;
		let context: AudioContext | undefined;
		const input = await LiveInput.open({
			worklet: liveWorklet,
			wasm: liveWasm,
			source: (audio) => {
				context = audio;
				player = audio.createBufferSource();
				player.buffer = decoded;
				player.loop = soak > 0;
				return player;
			},
		});
		await input.setProgram(program, layout);
		// The worklet writes nothing until the context runs, so the fixture starts with the first block.
		while (!input.running) await new Promise((resolve) => setTimeout(resolve, 20));
		// The fixture starts at a time on the context's clock, a while ahead, so the delay of a start
		// message to the audio thread (long under load) doesn't move it. The block the worklet counts at
		// that time is the context's block plus the offset between the two counts, which is read here.
		const differences: number[] = [];
		for (let i = 0; i < 40 && context; i++) {
			differences.push(
				input.blocks - Math.round((context.currentTime * SAMPLE_RATE) / BLOCK),
			);
			await new Promise((resolve) => setTimeout(resolve, 4));
		}
		const offset =
			differences.toSorted(
				(a, b) =>
					differences.filter((d) => d === b).length -
					differences.filter((d) => d === a).length,
			)[0] ?? 0;
		const startBlock = Math.round(((context?.currentTime ?? 0) * SAMPLE_RATE) / BLOCK) + 64;
		const first = startBlock + offset;
		const started = performance.now();
		player?.start((startBlock * BLOCK) / SAMPLE_RATE);

		const offline = Array.from({ length: fixtureBlocks }, (_, i) =>
			track.arrayAt("s", "spectrum", ((i + 1) * BLOCK) / SAMPLE_RATE + NUDGE),
		);
		const elapsed = () => (performance.now() - started) / 1000;
		const seen: { block: number; values: Float32Array }[] = [];

		await new Promise<void>((resolve) => {
			const tick = () => {
				input.analysis.snapshot();
				const written = input.blocks - first;
				const latest = input.analysis.arrayAt("s", "spectrum");
				if (soak === 0 && written > 0 && latest) {
					seen.push({ block: written - 1, values: latest });
				}
				const finished =
					soak > 0 ? elapsed() >= soak : written >= fixtureBlocks + 8 || elapsed() > 20;
				if (finished) resolve();
				else setTimeout(tick, 8);
			};
			tick();
		});

		// The frame reads the block the worklet last wrote, which starts `lag` blocks
		// after the fixture's first; the lag that fits every snapshot is found, not assumed.
		let best = { lag: -1, worst: Infinity, compared: 0 };
		for (let lag = 0; lag <= 4; lag++) {
			let worst = 0;
			let compared = 0;
			for (const { block, values } of seen) {
				const index = block - lag;
				const expected = offline[index];
				if (index < 0 || index >= fixtureBlocks || !expected) continue;
				if (values.every((v) => v === 0)) continue;
				compared += 1;
				for (let k = 0; k < values.length; k++) {
					worst = Math.max(worst, Math.abs((values[k] ?? NaN) - (expected[k] ?? NaN)));
				}
			}
			if (compared > 0 && worst < best.worst) best = { lag, worst, compared };
		}
		const matched = best.compared > 0 && best.worst < TOLERANCE ? best.compared : 0;

		const seconds = elapsed();
		const offsets = { [String(best.lag)]: matched };
		const blocksWritten = input.blocks - first;
		result = {
			state: "done",
			seconds,
			snapshots: seen.length,
			matched,
			offsets,
			worst: best.worst,
			blocksWritten,
			expectedBlocks: Math.floor((seconds * SAMPLE_RATE) / BLOCK),
			dropped: input.dropped,
			overruns: input.analysis.overruns,
		};
		await input.close();
	}

	onMount(() => {
		const soak = Number(new URLSearchParams(location.search).get("soak") ?? "0");
		run(soak).catch((error: unknown) => {
			result = {
				state: "error",
				message: error instanceof Error ? error.message : String(error),
			};
		});
	});
</script>

<main class="p-6 font-mono text-sm">
	<h1>Live tests</h1>
	<pre id="result">{result ? JSON.stringify(result) : "running"}</pre>
</main>
