import {
	type Asset,
	type ColorSpace,
	type Diagnostic,
	type FrameProgram,
	freeFrameProgram,
	type Incompatibility,
	type RenderPlan,
} from "$core";
import {
	type CameraPictures,
	CanvasTarget,
	type CompiledPlan,
	type DeviceLost,
	type FrameInputs,
	type FrameRate,
	giveTracks,
	type LiveInputs,
	LiveRecorder,
	type LiveValueSource,
	measureRefreshRate,
	type MediaFiles,
	planInput,
	Player,
	playerClock,
	ProgramError,
	readPixels,
	RecordedInputs,
	Renderer,
	type Size,
	startLiveInputs,
	type Timing,
	trackingBytes,
	trackingModels,
	trackingUrls,
	trackName,
	WebGl2Backend,
	WebGpuBackend,
} from "$runtime";
import type { PointTracks, Tracking, TrackingStatus } from "$runtime/tracking";
import { createContext, untrack } from "svelte";
import { SvelteMap } from "svelte/reactivity";

import { AfterPaint } from "./after-paint";
import { AudioAnalysis, type AudioSource } from "./audio/analysis";
import { LiveSession } from "./audio/live";
import { AudioPlayback } from "./audio/playback";
import { forgetLoss, lossRecorded, recordLoss } from "./gpu-loss";
import type { RendererChoice } from "./preferences.svelte";
import type { PreviewView } from "./preview-view.svelte";
import {
	PICTURE_MEMORY_LIMIT,
	PictureRecorder,
	PictureStore,
	RecordedPictures,
} from "./recorded-pictures";

export type PreviewError = {
	title: string;
	message: string;
	/** Lines of the program around the error. */
	snippet?: { number: number; code: string; highlight: boolean }[];
	/** Whether the preview offers to run the program again (`Preview.runAgain`). */
	runAgain?: boolean;
};

/** Lines of context shown around an error. */
const SNIPPET_RADIUS = 2;

/** Device losses this close together have one cause: most likely, the program. */
const LOSS_WINDOW_MS = 60_000;
/** Losses in a window after which a program isn't run again, each one resetting the GPU. */
const MAX_LOSSES = 3;
/** The message of the error `WebGpuBackend.create` throws when the browser gives no adapter. */
const NO_ADAPTER = "No WebGPU adapter is available.";
/** A frame that finishes this soon before a loss is counted as cut short by it. */
const FINISHED_BEFORE_LOSS_MS = 50;
/** How long the first recovery waits; each loss in a window doubles it. */
const RECOVERY_DELAY_MS = 1000;
/** While playing, the GPU time of one frame in this many is measured: the shown mean needs few. */
const GPU_TIMED_EVERY_FRAMES = 8;
/** And a frame is measured at least this often, so a slow playback still shows a value each second. */
const GPU_TIMED_EVERY_MS = 500;

/** How long a tracker loads before its notice says what it downloads: a quick start says nothing. */
const TRACKING_LOADING_MS = 500;

/** The backends a renderer can draw with. */
export type RendererKind = "webgpu" | "webgl2";

export type PlanProblem = {
	message: string;
	/** The links whose types don't fit their inputs. */
	links: readonly Diagnostic[];
};

/**
 * A renderer on a new device of the backend `choice` names. "auto" takes
 * WebGPU when the browser gives an adapter, else WebGL 2. Rejects when the
 * backend asked for isn't available.
 */
async function createRenderer(
	choice: RendererChoice,
): Promise<{ renderer: Renderer; kind: RendererKind }> {
	if (choice !== "webgl2") {
		try {
			return { renderer: new Renderer(await WebGpuBackend.create()), kind: "webgpu" };
		} catch (error) {
			if (choice === "webgpu") throw error;
		}
	}
	return { renderer: new Renderer(WebGl2Backend.create()), kind: "webgl2" };
}

/** Rejects a renderer request the user has since changed the backend of. */
const SUPERSEDED = new Error("The renderer was replaced before it was ready.");

function describeError(error: unknown): PreviewError {
	if (error instanceof ProgramError) {
		const [first] = error.diagnostics;
		const lines = error.code.split("\n");
		const line = first?.line;
		return {
			title: "Shader compilation failed",
			message: first?.message ?? error.message,
			...(line === undefined
				? {}
				: {
						snippet: lines
							.map((code, i) => ({ number: i + 1, code, highlight: i + 1 === line }))
							.slice(Math.max(0, line - 1 - SNIPPET_RADIUS), line + SNIPPET_RADIUS),
					}),
		};
	}
	return {
		title: "Preview unavailable",
		message: error instanceof Error ? error.message : String(error),
	};
}

/**
 * Draws the graph's shader: owns the GPU renderer (recreated if the device is
 * lost), the compiled program, the canvases of the preview areas it presents
 * to (each with its own zoom and pan), and playback.
 */
export class Preview {
	error = $state<PreviewError | null>(null);
	/** Why the project has no new plan, while the picture is the last one's. */
	planProblem = $state.raw<PlanProblem | null>(null);
	exportDialogOpen = $state(false);
	componentDialogOpen = $state(false);
	playing = $state(false);
	time = $state(0);
	frame = $state(0);
	/** The rate frames are drawn at while playing, once measured. */
	frameRate = $state.raw<FrameRate | undefined>();
	/** The display's refresh rate in Hz, once measured: what real-time playback can reach. */
	refreshRate = $state<number | undefined>();

	readonly player: Player;
	/** The block analysis of the project's audio, which the plans read. */
	readonly audio = new AudioAnalysis();
	/** The project's audio files, played with the clock. */
	private readonly audioOutput = new AudioPlayback();
	/** The live input of the project's microphone Audio Ins. */
	readonly live = new LiveSession();
	/** Why live audio isn't running, while it should be. */
	liveNotice = $state<PreviewError | null>(null);
	/** Why a device the plan reads (a gamepad nobody has pressed a button on) gives nothing. */
	inputNotice = $state<PreviewError | null>(null);
	/** Why a camera the plan reads gives no picture: refused, not found, in use, an insecure page. */
	cameraNotice = $state<PreviewError | null>(null);
	/** The cameras the plan shown reads, open while it is shown. */
	private cameras: { program: CompiledPlan; devices: string; release: () => void } | undefined;
	/** Why body tracking is loading or has stopped, when it says so: the page's own notice. */
	trackingNotice = $state<PreviewError | null>(null);
	/** An asset's name, as the project shows it, for the notices that name one (its id by default). */
	assetName: (asset: string) => string = (asset) => asset;
	/** The body tracking of the plan shown, made while the plan lists a tracker (`syncTracking`). */
	private tracking:
		| {
				instance: Tracking;
				trackers: CompiledPlan["trackers"];
				renderer: Renderer;
				/** Whether its camera trackers run: not while a recording plays. */
				cameras: boolean;
		  }
		| undefined;
	/** The renderer whose tracking is being made: its module is loading. */
	private trackingStarting: Renderer | undefined;
	/** Resolves once the tracking last started is made (`syncTracking`): at once when none is. */
	private trackingMade: Promise<void> = Promise.resolve();
	/** Whether a tracker has loaded for `TRACKING_LOADING_MS`, so its notice shows. */
	private trackingSlow = false;
	private trackingSlowTimer: ReturnType<typeof setTimeout> | undefined;
	/**
	 * The pictures of the cameras in the recordings made since the page loaded, which are never
	 * saved with the project: a reload loses them, and the recordings' values stay.
	 */
	readonly pictures = new PictureStore();
	/** Whether a recording is being made (`startRecording`). */
	recording = $state(false);
	/** The project time of the last frame recorded, in seconds. */
	recordingSeconds = $state(0);
	/**
	 * Why the webcam pictures of a recording stopped (no video encoder here, or the memory set
	 * aside for them is full) while its values go on; cleared by `startRecording`.
	 */
	recordingNotice = $state<PreviewError | null>(null);
	/** The recording playing in place of the devices (`playRecording`), or none. */
	replaying = $state.raw<{ asset: string; duration: number; pictures: boolean } | null>(null);
	private recorder: { values: LiveRecorder; pictures: PictureRecorder } | undefined;
	/** The plan and trackers the replay last gave its tracks to: a new one is given all of them. */
	private replayTracked:
		{ program: CompiledPlan; trackers: CompiledPlan["trackers"] } | undefined;
	private replay:
		{ asset: string; inputs: RecordedInputs; pictures: RecordedPictures } | undefined;
	private liveRedraw: ReturnType<typeof setInterval> | undefined;
	private audioSources: AudioSource[] = [];

	/** Each preview area's zoom and pan, by area id. */
	private views = new SvelteMap<string, PreviewView>();
	/** The preview area last used: menus zoom it, and the canvas can follow its size. */
	activeArea = $state<string | null>(null);
	/** Each preview area's size in device pixels, by area id. */
	private paneSizes = new SvelteMap<string, Size>();

	/** The backend the renderer draws with, once it's up. Plans are made for it, so it's set before any. */
	backend = $state<RendererKind | undefined>();
	private choice: RendererChoice = "auto";
	/** Bumped when the choice changes, so a renderer still being made is discarded. */
	private generation = 0;
	/**
	 * What the project can't run on the backend in use. Shown in place of the
	 * picture, which the preview doesn't draw while there are any.
	 */
	report = $state.raw<readonly Incompatibility[]>([]);

	private renderer: Renderer | undefined;
	private rendererRequest: Promise<Renderer> | undefined;
	/** The canvas each preview area shows, by area id: the active one's gives the live values. */
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- never displayed
	private areaCanvases = new Map<string, HTMLCanvasElement>();
	/** The devices the plan's live values (the cursor) come from, while the plan reads any. */
	private inputs: { names: readonly string[]; devices: LiveInputs } | undefined;
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- only drawn to, never displayed
	private targets = new Map<HTMLCanvasElement, CanvasTarget | undefined>();
	private size = $state<Size>({ width: 0, height: 0 });
	private colorSpace = $state<ColorSpace>("srgb");

	private source: RenderPlan | undefined;
	/**
	 * The frame programs of the plans given to `setSource`, which the preview
	 * owns. Each is freed at the first draw after neither the source, the
	 * program nor a compile reads it, so no draw in progress loses it.
	 */
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- never displayed
	private frames = new Set<FrameProgram>();
	/** The plans being compiled. */
	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- never displayed
	private compiling = new Set<RenderPlan>();
	private readonly afterPaint = new AfterPaint();
	/** Settles once the newest plan has compiled, or failed to. */
	private compilation: Promise<void> = Promise.resolve();
	/** The plan's key (see `GraphModel.planKey`): equal keys share a compiled program. */
	private sourceKey = "";
	private program = $state.raw<CompiledPlan | undefined>();
	/** The code and textures of the newest plan asked for, compiled or not. */
	private programCode: string | undefined;
	/** Times the device was lost lately. */
	private losses: number[] = [];
	/** The plan that kept losing the device, as `programCode`: it won't run until it changes. */
	private blockedCode: string | undefined;
	private recovery: ReturnType<typeof setTimeout> | undefined;
	/**
	 * Whether the program isn't run until `runAgain`: the device was lost with one of its frames
	 * unfinished, so it is the likely cause, and running it again could take the GPU from the whole browser.
	 */
	private halted = false;
	/** Whether a loss is recorded in storage, to forget it once a frame finishes. */
	private lossRecorded = false;
	/** Frames submitted to the renderer and not yet finished. */
	private inFlight = {
		renderer: undefined as Renderer | undefined,
		count: 0,
		finishedAt: -Infinity,
	};
	private mediaFiles: MediaFiles = () => undefined;
	private destroyed = false;
	private measuringRefreshRate = false;
	/** Playing frames since the GPU time of one was measured, and when that was. */
	private framesSinceTimed = 0;
	private lastTimedAt = 0;
	/** Whether a pause came while measuring the refresh rate, which then measures again. */
	private remeasureRefreshRate = false;
	/** Times playback started, telling whether it did during a measure. */
	private playStarts = 0;

	constructor(timing: Timing = { fps: 60, realtime: true }) {
		this.player = new Player(playerClock(timing.fps, timing.realtime), timing, (frame) =>
			this.draw(frame),
		);
		this.measureRefreshRate();
	}

	/**
	 * Show a preview area with its own zoom and pan; returns a function
	 * removing it. The area's component owns `view`, so it never outlives it.
	 */
	addArea(areaId: string, view: PreviewView): () => void {
		// Called from effects, which must not depend on what this reads.
		untrack(() => {
			view.resolution = this.size;
			this.views.set(areaId, view);
			this.activeArea ??= areaId;
		});
		return () => {
			if (this.views.get(areaId) !== view) return;
			this.views.delete(areaId);
			this.paneSizes.delete(areaId);
			if (this.activeArea === areaId)
				this.activeArea = this.views.keys().next().value ?? null;
		};
	}

	/** The active preview area's zoom and pan, if a preview area is open. */
	get view(): PreviewView | undefined {
		return this.activeArea === null ? undefined : this.views.get(this.activeArea);
	}

	/** Report a preview area's size in device pixels. */
	setPaneSize(areaId: string, size: Size) {
		// A hidden or collapsed pane keeps its last size, which a canvas
		// following it couldn't render at anyway.
		if (size.width === 0 || size.height === 0) return;
		this.paneSizes.set(areaId, size);
	}

	/**
	 * The active preview area's size in device pixels: what a canvas
	 * following the preview renders at. Undefined until it's laid out.
	 */
	get paneSize(): Size | undefined {
		return this.activeArea === null ? undefined : this.paneSizes.get(this.activeArea);
	}

	/** The renderer the user chose: "auto" takes WebGPU where the browser has it. */
	get rendererChoice(): RendererChoice {
		return this.choice;
	}

	/**
	 * Draw with `choice` from now on. The renderer is made again, so `backend`
	 * is undefined until then, and the plans with it.
	 */
	setBackendChoice(choice: RendererChoice) {
		if (choice === this.choice) return;
		this.choice = choice;
		this.generation++;
		for (const canvas of this.targets.keys()) {
			this.targets.get(canvas)?.destroy();
			this.targets.set(canvas, undefined);
		}
		this.program?.destroy();
		this.program = undefined;
		this.programCode = undefined;
		this.renderer?.destroy();
		this.renderer = undefined;
		this.rendererRequest = undefined;
		this.backend = undefined;
		this.report = [];
		this.error = null;
		this.losses = [];
		this.blockedCode = undefined;
		this.halted = false;
		clearTimeout(this.recovery);
	}

	/** Run the program again after a device loss it was halted by. */
	runAgain() {
		forgetLoss();
		this.lossRecorded = false;
		this.halted = false;
		this.losses = [];
		this.blockedCode = undefined;
		this.error = null;
		if (this.source) this.setSource(this.source, this.sourceKey, this.report);
	}

	/** Make the renderer, if there isn't one yet; the preview then has a `backend`. */
	prepare() {
		this.ensureRenderer().catch(() => undefined);
	}

	/**
	 * Present on `canvas` from now on; returns a function detaching it. The canvas of the preview
	 * area `areaId`, if it is one, is what the live values (the cursor) are measured on while
	 * that area is the active one.
	 */
	attach(canvas: HTMLCanvasElement, areaId?: string): () => void {
		this.targets.set(canvas, undefined);
		if (areaId !== undefined) this.areaCanvases.set(areaId, canvas);
		// A failure is shown as the preview's error.
		this.ensureRenderer().then(
			() => {
				this.connectCanvases();
			},
			() => undefined,
		);
		return () => {
			this.targets.get(canvas)?.destroy();
			this.targets.delete(canvas);
			if (areaId !== undefined && this.areaCanvases.get(areaId) === canvas)
				this.areaCanvases.delete(areaId);
		};
	}

	/** Set the render resolution and colour space of the canvases. */
	configure(size: Size, colorSpace: ColorSpace) {
		this.size = size;
		for (const view of this.views.values()) view.resolution = size;
		this.colorSpace = colorSpace;
		let cleared = false;
		for (const target of this.targets.values())
			if (target?.configure(size, colorSpace)) cleared = true;
		// A resize follows its pane's layout, after this frame's draw: drawing
		// again on the next frame would show the cleared canvas until then,
		// so for as long as the pane keeps resizing.
		if (cleared) this.player.drawNow();
		else this.player.invalidate();
	}

	setTiming(timing: Timing) {
		this.player.setTiming(timing);
		this.syncPlayback();
	}

	/** Read the files of the project's assets from `files`, and draw again with them. */
	setMediaFiles(files: MediaFiles) {
		this.mediaFiles = files;
		this.renderer?.media.setFiles(files);
		this.player.invalidate();
	}

	/**
	 * Runs `update`, which gives the preview its plan, once the edit calling for
	 * it has been painted. A later call takes its place.
	 */
	sourceAfterPaint(update: () => void) {
		this.afterPaint.schedule(update);
	}

	/** Forgets a plan still to be made: the one shown is what the project asks for. */
	dropPendingSource() {
		this.afterPaint.cancel();
	}

	/** Resolves once the program is made from the project as it is now. Await before reading a frame. */
	async upToDate(): Promise<void> {
		this.afterPaint.flush();
		await this.compilation;
	}

	/**
	 * Show a newly generated plan; uniform-only changes skip recompiling. The
	 * preview takes the plan's frame program and frees it. Given what the project
	 * can't run on the backend in use, nothing is drawn until that changes.
	 */
	setSource(source: RenderPlan, key: string, incompatibilities: readonly Incompatibility[] = []) {
		this.frames.add(source.frame);
		const previous = this.source;
		this.source = source;
		if (previous && previous.player !== source.player) previous.player.free();
		this.sourceKey = key;
		this.report = incompatibilities;
		if (incompatibilities.length > 0) {
			this.programCode = undefined;
			this.program?.destroy();
			this.program = undefined;
			this.error = null;
			this.player.invalidate();
			return;
		}
		if (!this.halted && key !== this.programCode && lossRecorded(key)) {
			this.lossRecorded = true;
			this.halt("The GPU was reset the last time this program was drawn");
		}
		if (this.halted) return;
		if (key === this.blockedCode) return;
		if (this.blockedCode !== undefined) {
			this.blockedCode = undefined;
			this.losses = [];
		}
		if (key === this.programCode) {
			this.program?.update(planInput(source));
			this.player.invalidate();
			return;
		}
		this.programCode = key;
		this.compiling.add(source);
		const input = planInput(source);
		this.compilation = this.ensureRenderer()
			.then((renderer) => {
				this.measureFramesInFlight(renderer);
				return renderer.compile(input);
			})
			.finally(() => this.compiling.delete(source))
			.then(
				(compiled) => {
					if (this.programCode !== key || this.destroyed) {
						compiled.destroy();
						return;
					}
					this.program?.destroy();
					this.program = compiled;
					compiled.setBlockSource(this.audio);
					if (this.source) compiled.update(planInput(this.source));
					this.error = null;
					this.player.invalidate();
				},
				(error: unknown) => {
					if (this.programCode !== key) return;
					this.error = describeError(error);
				},
			);
	}

	/** Change some uniforms of the plan shown, which needs nothing else of it. */
	updateUniforms(changes: RenderPlan["uniforms"]) {
		if (!this.source || Object.keys(changes).length === 0) return;
		this.source = { ...this.source, uniforms: { ...this.source.uniforms, ...changes } };
		this.program?.updateUniforms(changes);
		this.player.invalidate();
	}

	play() {
		this.player.play();
		this.syncPlayback();
		this.syncAudio();
	}

	pause() {
		this.player.pause();
		this.syncPlayback();
		this.syncAudio();
	}

	toggle() {
		this.player.toggle();
		this.syncPlayback();
		this.syncAudio();
	}

	/**
	 * Starts recording the live values the plan reads (and the pictures of its webcams) as the
	 * project plays. The project starts again from 0, simulations included, as an export runs it,
	 * and plays in real time; a recording playing stops first. `stopRecording` ends it.
	 */
	startRecording() {
		if (this.recorder) return;
		this.stopReplay();
		this.recordingNotice = null;
		this.recordingSeconds = 0;
		this.recorder = {
			values: new LiveRecorder(),
			pictures: new PictureRecorder(
				Math.max(0, PICTURE_MEMORY_LIMIT - this.pictures.bytes),
				(notice) => {
					this.recordingNotice = notice;
				},
			),
		};
		this.recording = true;
		// The body tracking's points are kept from now on, the ones it has already too.
		this.tracking?.instance.resend();
		this.startFromZero();
	}

	/**
	 * Goes back to the start of the project and draws its first frame, which restarts simulations
	 * and has an export from the start (which draws it first) and a playback start alike, then
	 * plays.
	 */
	private startFromZero() {
		this.seek(0);
		this.player.drawNow();
		this.play();
	}

	/**
	 * Ends the recording, if one is being made, and gives its file to `save`, which puts it in the
	 * project as an asset and returns it (the editor's `GraphManager.addRecording`). Its webcam
	 * pictures are kept in memory under the asset until the page reloads (`pictures`). Resolves to
	 * the asset, or to nothing when no frame was recorded.
	 */
	async stopRecording(save: (bytes: Uint8Array) => Asset): Promise<Asset | undefined> {
		const recorder = this.recorder;
		if (!recorder) return undefined;
		this.recorder = undefined;
		this.recording = false;
		const bytes = recorder.values.finish();
		const videos = await recorder.pictures.finish();
		if (!bytes) return undefined;
		const asset = save(bytes);
		this.pictures.set(asset.id, videos);
		return asset;
	}

	/** Ends the recording being made, keeping nothing of it. */
	async cancelRecording() {
		const recorder = this.recorder;
		if (!recorder) return;
		this.recorder = undefined;
		this.recording = false;
		await recorder.pictures.cancel();
	}

	/**
	 * Plays the recording `asset` in place of the devices (nothing is listened to, no gamepad is
	 * read and no camera is open) from the start of the project, with the webcam pictures
	 * recorded with it while they are in memory, and with `undefined` stops it, giving the devices
	 * back. Throws, saying why, for a recording that is damaged.
	 */
	async playRecording(asset: string | undefined) {
		if (asset === undefined) {
			this.stopReplay();
			return;
		}
		if (this.recorder) throw new Error("A recording is being made: stop it first.");
		const opened = await this.openReplay(asset);
		this.stopReplay();
		this.replay = { asset, ...opened };
		this.replaying = {
			asset,
			duration: opened.inputs.duration,
			pictures: opened.pictures.any,
		};
		this.inputs?.devices.stop();
		this.inputs = undefined;
		this.inputNotice = null;
		this.renderer?.media.replayCameras(opened.pictures);
		this.syncCameras(this.program);
		this.syncTracking(this.program);
		this.startFromZero();
	}

	/**
	 * The recording `asset` opened for frames drawn apart from the preview's (an export's), with
	 * a playback state of its own: the preview's, if it plays the same, isn't disturbed. Free it
	 * with `closeReplay`. Throws, saying why, for a recording that is damaged or has no file.
	 */
	async openReplay(
		asset: string,
	): Promise<{ inputs: RecordedInputs; pictures: RecordedPictures }> {
		const file = this.mediaFiles(asset);
		if (!file) throw new Error("The recording's file isn't there.");
		const inputs = new RecordedInputs(new Uint8Array(await file.arrayBuffer()));
		try {
			const pictures = await RecordedPictures.open(this.pictures.get(asset), () => undefined);
			return { inputs, pictures };
		} catch (error) {
			inputs.free();
			throw error;
		}
	}

	closeReplay(replay: { inputs: RecordedInputs; pictures: RecordedPictures }) {
		replay.pictures.close();
		replay.inputs.free();
	}

	/**
	 * Has the frames drawn show `pictures` in place of the cameras until the returned function is
	 * called, which gives back what showed before: a video export from a recording.
	 */
	showPictures(pictures: CameraPictures): () => void {
		const media = this.renderer?.media;
		media?.replayCameras(pictures);
		return () => {
			media?.replayCameras(this.replay?.pictures);
		};
	}

	private stopReplay() {
		const replay = this.replay;
		if (!replay) return;
		this.replay = undefined;
		this.replaying = null;
		this.replayTracked = undefined;
		this.renderer?.media.replayCameras(undefined);
		replay.pictures.close();
		replay.inputs.free();
		// The next frame starts the devices and opens the cameras again.
		this.player.invalidate();
	}

	/**
	 * Gives the plan shown the body tracking's points the replay holds for the frame drawn. A new
	 * plan, or a jump in time, gives all of them.
	 */
	private giveReplayTracks(program: CompiledPlan) {
		if (!this.replay) return;
		const last = this.replayTracked;
		const all = last?.program !== program || last.trackers !== program.trackers;
		giveTracks(this.replay.inputs, program, all);
		this.replayTracked = { program, trackers: program.trackers };
	}

	/** Jump to `time` seconds (on the frame grid at a fixed frame rate). */
	seek(time: number) {
		this.replay?.inputs.seek();
		this.replayTracked = undefined;
		this.player.seek(time);
		this.syncPlayback();
		this.syncAudio();
	}

	/** Pause and move by whole frames. */
	step(frames: number) {
		// A step forward is the next frame, which shows what happened since the last: only going back is a jump.
		if (frames < 0) this.replay?.inputs.seek();
		this.player.step(frames);
		this.syncPlayback();
		this.syncAudio();
	}

	/**
	 * Analyse the audio of the project from `sources`, and play `sources` with the
	 * clock. The analysis follows edits; playback starts at the next transport action.
	 * `project` gives the project's JSON, and is only asked for it when there is
	 * audio to run; `microphone` tells whether it has a microphone input.
	 */
	setAudio(project: () => string, sources: AudioSource[], microphone: boolean) {
		this.audioSources = sources;
		this.audio.update(project, sources);
		void this.live.update(microphone ? project() : "").then((reason) => {
			if (this.destroyed) return;
			this.liveNotice =
				reason === null ? null : { title: "Live audio unavailable", message: reason };
			this.updateLiveRedraw();
			this.player.invalidate();
		});
	}

	/** While the transport is paused, a live input still changes the frame, so frames are drawn on a timer. */
	private updateLiveRedraw() {
		const redraw = this.live.analysis !== undefined && !this.player.playing;
		if (redraw && this.liveRedraw === undefined) {
			this.liveRedraw = setInterval(() => {
				this.player.invalidate();
			}, 1000 / 30);
		} else if (!redraw && this.liveRedraw !== undefined) {
			clearInterval(this.liveRedraw);
			this.liveRedraw = undefined;
		}
	}

	/** The canvas resolution and colour space, which exports use. */
	get output(): { size: Size; colorSpace: ColorSpace } {
		return { size: this.size, colorSpace: this.colorSpace };
	}

	/**
	 * Draw `frame` and read it back as straight-alpha RGBA, 8 bits per channel,
	 * by default at the canvas resolution and in its colour space, its
	 * simulations stepping in `state` (the preview's by default).
	 */
	async readFrame(
		frame: FrameInputs,
		size: Size = this.size,
		colorSpace: ColorSpace = this.colorSpace,
		state?: CompiledPlan,
	): Promise<Uint8ClampedArray<ArrayBuffer>> {
		const renderer = await this.ensureRenderer();
		const plan = state ?? this.program;
		if (!plan) throw new Error("The shader hasn't compiled yet.");
		return readPixels(renderer, plan, frame, size, colorSpace);
	}

	/** Whether the shader keeps state between frames, which a frame then depends on. */
	get simulates(): boolean {
		return this.program?.simulates ?? false;
	}

	/**
	 * A copy of the program with its own simulation state, for frames drawn
	 * apart from the preview's (an export's). Destroy it once done.
	 */
	forkProgram(live?: LiveValueSource): CompiledPlan {
		if (!this.program) throw new Error("The shader hasn't compiled yet.");
		const forked = this.program.fork();
		// Frames drawn apart from the preview's have the live values' defaults unless the caller
		// gives some (a recording's, see `openReplay`).
		forked.setLiveSource(live);
		return forked;
	}

	/** Draw `frames` at `size` without reading them back, to step the simulations in `state`. */
	async simulate(
		frames: Iterable<FrameInputs>,
		size: Size,
		state: CompiledPlan,
		signal?: AbortSignal,
		/** Called before each frame is drawn: where a recording moves to the frame. */
		prepare?: (frame: FrameInputs) => void | Promise<void>,
	) {
		await this.ensureRenderer();
		for (const frame of frames) {
			if (signal?.aborted) throw new DOMException("The export was cancelled.", "AbortError");
			await prepare?.(frame);
			await state.draw(frame, {
				size,
				colour: this.colorSpace,
				presentation: { to: "none" },
			});
			await this.renderer?.backend.done();
		}
	}

	/** The frame shown, as a PNG at the canvas resolution. */
	async captureFrame(): Promise<Blob> {
		await this.upToDate();
		const { size, colorSpace } = this.output;
		const pixels = await this.readFrame(this.player.now);
		const canvas = new OffscreenCanvas(size.width, size.height);
		const context = canvas.getContext("2d", { colorSpace });
		if (!context) throw new Error("Couldn't create a 2D canvas to encode the image.");
		context.putImageData(new ImageData(pixels, size.width, size.height, { colorSpace }), 0, 0);
		return canvas.convertToBlob({ type: "image/png" });
	}

	destroy() {
		this.destroyed = true;
		this.afterPaint.cancel();
		clearInterval(this.liveRedraw);
		void this.live.stop();
		this.audio.destroy();
		this.audioOutput.destroy();
		clearTimeout(this.recovery);
		this.player.destroy();
		this.inputs?.devices.stop();
		this.inputs = undefined;
		this.cameras?.release();
		this.cameras = undefined;
		this.stopTracking();
		void this.recorder?.pictures.cancel();
		this.recorder = undefined;
		this.replay?.pictures.close();
		this.replay?.inputs.free();
		this.replay = undefined;
		this.program?.destroy();
		this.source?.player.free();
		for (const target of this.targets.values()) target?.destroy();
		this.renderer?.destroy();
		for (const frame of this.frames) freeFrameProgram(frame);
		this.frames.clear();
	}

	/** Frees the frame programs nothing reads any more. */
	private releaseFrames() {
		// A single frame program is the source's.
		if (this.frames.size <= 1) return;
		const compiling = [...this.compiling];
		const read = (frame: FrameProgram) =>
			this.source?.frame === frame || compiling.some((plan) => plan.frame === frame);
		for (const frame of this.frames) {
			if (read(frame)) continue;
			this.frames.delete(frame);
			freeFrameProgram(frame);
		}
	}

	/**
	 * Has the renderer time the GPU's completions, which submits work: only once a program
	 * is going to draw, so a halted preview submits nothing.
	 */
	private measureFramesInFlight(renderer: Renderer) {
		void renderer.framesInFlight.then((frames) => {
			if (this.renderer === renderer) this.player.maxFramesInFlight = frames;
		});
	}

	private ensureRenderer(): Promise<Renderer> {
		if (this.rendererRequest) return this.rendererRequest;
		const generation = this.generation;
		this.rendererRequest = createRenderer(this.backend ?? this.choice).then(
			({ renderer, kind }) => {
				if (generation !== this.generation) {
					renderer.destroy();
					throw SUPERSEDED;
				}
				this.renderer = renderer;
				this.inFlight = { renderer, count: 0, finishedAt: -Infinity };
				this.backend = kind;
				this.connectCanvases();
				renderer.media.setFiles(this.mediaFiles);
				renderer.media.replayCameras(this.replay?.pictures);
				renderer.media.onChange = () => {
					this.player.invalidate();
				};
				renderer.onError = (message) => {
					if (this.error) return;
					console.error("[preview] GPU error:", message);
					this.error = { title: "GPU error", message };
				};
				void renderer.lost.then((info) => {
					if (this.renderer === renderer) this.recover(info);
				});
				return renderer;
			},
			(error: unknown) => {
				if (generation !== this.generation) throw SUPERSEDED;
				this.error = describeError(error);
				throw error;
			},
		);
		return this.rendererRequest;
	}

	/**
	 * After a device loss, start over with a new device: canvas, then program,
	 * unless losses keep following that program. A shader can hang the GPU,
	 * which then resets, so running it again would only do so again.
	 */
	private recover(info: DeviceLost) {
		if (this.destroyed || info.reason === "destroyed") return;
		console.warn("[preview] GPU device lost, recreating it:", info.message);
		const now = performance.now();
		// A loss can report the frame it cut short as finished before it reports itself.
		const unfinished =
			(this.inFlight.count > 0 || now - this.inFlight.finishedAt < FINISHED_BEFORE_LOSS_MS) &&
			this.program !== undefined;
		this.losses = [...this.losses.filter((t) => now - t < LOSS_WINDOW_MS), now];
		if (unfinished) {
			// Each reset counts against the browser, which stops giving out the GPU after a few,
			// so the program that was running isn't run again until the user says so.
			// The program that was drawing, which a newer source still waiting to compile isn't.
			recordLoss(this.programCode ?? this.sourceKey);
			this.lossRecorded = true;
			this.halt("The GPU was reset while this program was being drawn");
		} else if (this.losses.length >= MAX_LOSSES) {
			this.blockedCode = this.programCode;
			this.error = {
				title: "The GPU keeps resetting",
				message:
					"This shader stopped running, as the GPU reset each time it was drawn. Changing the graph tries again.",
			};
		}
		this.renderer = undefined;
		this.rendererRequest = undefined;
		this.program = undefined;
		this.programCode = undefined;
		for (const canvas of this.targets.keys()) this.targets.set(canvas, undefined);
		clearTimeout(this.recovery);
		this.recovery = setTimeout(
			() => {
				this.ensureRenderer().then(
					() => {
						this.connectCanvases();
						if (this.source) this.setSource(this.source, this.sourceKey, this.report);
					},
					(error: unknown) => {
						if (error instanceof Error && error.message === NO_ADAPTER) {
							this.error = {
								title: "The browser gives no GPU any more",
								message:
									"After the GPU was reset, the browser gives this page no WebGPU adapter. Save the project first (File, Save): the editor keeps nothing that isn't saved. Then reload the page, which lifts a block on this site; if the GPU is still not back, restart the browser.",
							};
						}
					},
				);
			},
			RECOVERY_DELAY_MS * 2 ** (this.losses.length - 1),
		);
	}

	/** Stops running the program until `runAgain`, and says why. */
	private halt(reason: string) {
		this.halted = true;
		this.error = {
			title: "Drawing stopped",
			message: `${reason}, so it isn't drawn again by itself: each reset counts against the browser, which turns the GPU off for good after a few. The editor works as before, and changing the graph doesn't run it either.`,
			runAgain: true,
		};
	}

	private connectCanvases() {
		const renderer = this.renderer;
		if (!renderer) return;
		for (const [canvas, target] of this.targets) {
			if (target) continue;
			const created = new CanvasTarget(renderer, canvas);
			created.configure(this.size, this.colorSpace);
			this.targets.set(canvas, created);
		}
		this.player.invalidate();
	}

	/** Draw `frame`; resolves when the GPU has finished it, if it drew. */
	private draw(frame: FrameInputs): Promise<void> | undefined {
		this.time = frame.time;
		this.frame = frame.frame;
		this.frameRate = this.player.meter.rate;
		this.releaseFrames();
		const program = this.program;
		this.syncInputs(program);
		this.syncCameras(program);
		this.syncTracking(program);
		if (!program) return undefined;
		this.inputs?.devices.advance(frame.frame, this.player.playing);
		this.tracking?.instance.advance();
		this.trackFiles(program, frame);
		if (this.replay) {
			this.replay.inputs.advance(frame.time);
			this.replay.pictures.advance(frame.time);
			this.giveReplayTracks(program);
		}
		this.record(program, frame.time);
		this.live.analysis?.snapshot();
		program.setBlockSource(this.live.analysis ?? this.audio);
		const timing = this.timesGpu() ? this.renderer?.timer?.begin() : undefined;
		// The frame is in flight once every target has submitted it, so the player
		// waits on the GPU for it rather than on work still being recorded.
		const rendering = Promise.all(
			[...this.targets.values()].flatMap((target) =>
				target ? [target.render(program, frame, timing)] : [],
			),
		);
		// A frame that only requests media submits nothing, so the GPU meter keeps its value.
		void rendering.then(async (submitted) => {
			const seconds = await timing?.end();
			if (submitted.includes(true) && seconds !== undefined) {
				this.player.meter.recordGpuTime(seconds);
			}
		});
		const inFlight = this.inFlight;
		return rendering.then(async (submitted) => {
			if (!submitted.includes(true)) return;
			inFlight.count += 1;
			try {
				await this.renderer?.backend.done();
				if (this.lossRecorded && this.renderer === inFlight.renderer) {
					forgetLoss();
					this.lossRecorded = false;
				}
			} finally {
				inFlight.count -= 1;
				inFlight.finishedAt = performance.now();
			}
		});
	}

	/** Whether the plan reads a camera, which the export has to ask the page's visitors for. */
	readsCamera(): boolean {
		return (this.program?.drawnCameras.length ?? 0) > 0;
	}

	/** Whether the plan shown reads live values, a camera or a tracker, which is what a recording keeps. */
	readsLive(): boolean {
		return (
			(this.program?.liveNames.length ?? 0) > 0 || this.readsCamera() || this.readsTracking()
		);
	}

	/** Whether the plan shown has a camera's body tracking, which an export's note names with the Webcam. */
	readsTracking(): boolean {
		return this.program?.trackers.some((tracker) => tracker.kind === "camera") ?? false;
	}

	/** The trackers the plan shown lists: a camera's, and a video's or an image's points. */
	get trackers(): CompiledPlan["trackers"] {
		return this.program?.trackers ?? [];
	}

	/**
	 * Makes the body tracking the plan shown lists its trackers for, gives it each new plan, and
	 * stops it when none is listed or a recording plays. A plan without trackers loads nothing:
	 * the tracking module is imported only for one that has.
	 */
	private syncTracking(program: CompiledPlan | undefined) {
		const renderer = this.renderer;
		if (!program || !renderer || program.trackers.length === 0) {
			this.stopTracking();
			return;
		}
		// A recording plays its cameras' points back: only the files are analysed then.
		const cameras = this.replay === undefined;
		const tracking = this.tracking;
		if (tracking?.renderer === renderer) {
			// An edit that keeps the shader updates the plan in place, with a new list of trackers.
			if (tracking.trackers !== program.trackers || tracking.cameras !== cameras) {
				tracking.trackers = program.trackers;
				tracking.cameras = cameras;
				tracking.instance.sync(program, { cameras });
			}
			return;
		}
		if (this.trackingStarting === renderer) return;
		this.stopTracking();
		this.trackingStarting = renderer;
		this.trackingMade = import("$runtime/tracking").then(
			({ Tracking: TrackingClass, Analysis }) => {
				// A stop, or another renderer, since the import began: this one is not wanted.
				if (this.trackingStarting !== renderer || this.destroyed) return;
				this.trackingStarting = undefined;
				const base = import.meta.env.BASE_URL;
				this.tracking = {
					instance: new TrackingClass({
						media: renderer.media,
						urls: trackingUrls(`${base}tracking`),
						changed: () => {
							this.refreshTrackingNotice();
							this.player.invalidate();
						},
						points: (file) => new Analysis({ media: renderer.media, ...file }),
						listen: (tracker, person, set, values) => {
							this.recorder?.values.track(trackName(tracker, person, set), values);
						},
					}),
					trackers: [],
					renderer,
					cameras: true,
				};
				this.syncTracking(this.program);
			},
		);
	}

	/**
	 * The analysed points of the file the plan shown lists for `tracker`'s picture and models, once
	 * `filesReady` has resolved; undefined when there is none. An export writes them.
	 */
	trackingPoints(tracker: Parameters<Tracking["pointsOf"]>[0]): PointTracks | undefined {
		return this.tracking?.instance.pointsOf(tracker);
	}

	/**
	 * Gives the plan `frame`'s inputs' points of the files it reads (`trackFiles`' plan), which
	 * must be the plan being drawn. Nothing happens for a plan without files.
	 */
	trackFiles(plan: CompiledPlan, frame: FrameInputs) {
		this.tracking?.instance.beforeFrame(plan, frame);
	}

	/**
	 * Resolves once the files the plan shown reads are analysed, rejecting with the first failure's
	 * sentence or when `signal` aborts. The tracking's notice shows the progress meanwhile.
	 */
	async filesReady(signal?: AbortSignal): Promise<void> {
		await this.upToDate();
		this.syncTracking(this.program);
		await this.trackingMade;
		const instance = this.tracking?.instance;
		if (!instance) return;
		await new Promise<void>((resolve, reject) => {
			const abort = () => {
				signal?.removeEventListener("abort", abort);
				reject(new DOMException("The export was cancelled.", "AbortError"));
			};
			if (signal?.aborted) {
				abort();
				return;
			}
			signal?.addEventListener("abort", abort, { once: true });
			instance.ready().then(
				() => {
					signal?.removeEventListener("abort", abort);
					resolve();
				},
				(error: unknown) => {
					signal?.removeEventListener("abort", abort);
					reject(error instanceof Error ? error : new Error(String(error)));
				},
			);
		});
	}

	/** Ends the body tracking, if there is one, and its notice. */
	private stopTracking() {
		this.trackingStarting = undefined;
		this.tracking?.instance.stop();
		this.tracking = undefined;
		clearTimeout(this.trackingSlowTimer);
		this.trackingSlowTimer = undefined;
		this.trackingSlow = false;
		this.trackingNotice = null;
	}

	/** Sets the tracking notice: a stopped tracker's sentence, or what a slow load downloads. */
	private refreshTrackingNotice() {
		const instance = this.tracking?.instance;
		const states: readonly TrackingStatus[] = instance?.states ?? [];
		const failed = states.find((status) => status.state.state === "failed");
		const loading = states.some((status) => status.state.state === "loading");
		if (!loading) {
			clearTimeout(this.trackingSlowTimer);
			this.trackingSlowTimer = undefined;
			this.trackingSlow = false;
		} else if (!this.trackingSlow && this.trackingSlowTimer === undefined) {
			this.trackingSlowTimer = setTimeout(() => {
				this.trackingSlowTimer = undefined;
				this.trackingSlow = true;
				this.refreshTrackingNotice();
			}, TRACKING_LOADING_MS);
		}
		// The camera's own notice says a camera's problem, so it isn't said twice.
		// The analysis of a video or an image shows how far it is: the least advanced one.
		const analysing = states
			.flatMap((status) =>
				status.state.state === "running" &&
				"progress" in status.state &&
				status.state.progress < 1
					? [{ source: status.source, progress: status.state.progress }]
					: [],
			)
			.sort((a, b) => a.progress - b.progress)[0];
		if (
			failed?.state.state === "failed" &&
			failed.state.message !== this.cameraNotice?.message
		) {
			this.trackingNotice = { title: "Body tracking stopped", message: failed.state.message };
		} else if (analysing) {
			this.trackingNotice = {
				title: `Tracking ${this.assetName(analysing.source)}`,
				message: `${String(Math.floor(analysing.progress * 100))}%`,
			};
		} else if (loading && this.trackingSlow && this.tracking) {
			// Two trackers on one model download it once.
			const models = this.tracking.trackers
				.flatMap(trackingModels)
				.filter((model, at, all) => all.indexOf(model) === at);
			const megabytes = Math.round(trackingBytes(models) / 1e6);
			this.trackingNotice = {
				title: "Loading body tracking",
				message: `Downloads ${String(megabytes)} MB, once.`,
			};
		} else {
			this.trackingNotice = null;
		}
	}

	/**
	 * What the recording `asset` holds: the names of its live values, and whether it has the points of
	 * a body tracking. Throws for a damaged file, and gives none when the file isn't there.
	 */
	async recordingHolds(asset: string): Promise<{ names: string[]; tracking: boolean }> {
		const file = this.mediaFiles(asset);
		if (!file) return { names: [], tracking: false };
		const inputs = new RecordedInputs(new Uint8Array(await file.arrayBuffer()));
		try {
			return { names: [...inputs.names], tracking: inputs.tracks.length > 0 };
		} finally {
			inputs.free();
		}
	}

	/**
	 * Has every frame drawn until the returned function is called show the camera's picture as it
	 * is now, which is what a video export of a project with a Webcam shows.
	 */
	holdCameras(): () => void {
		return this.renderer?.media.holdCameras() ?? (() => undefined);
	}

	/**
	 * Opens the cameras `program` reads while it is the plan shown, and closes them (the camera's
	 * light goes off) when no plan reads them. A paused preview keeps them open and shows the
	 * picture it had, drawing a new one only when something else asks for a frame.
	 */
	private syncCameras(shown: CompiledPlan | undefined) {
		// A recording's pictures stand in for the cameras, which stay closed meanwhile.
		const program = this.replay ? undefined : shown;
		// A plan is updated in place, and its cameras can change with it: the devices are compared too.
		const cameras = program?.cameras ?? [];
		const devices = JSON.stringify(cameras);
		const current = this.cameras;
		if (
			current
				? current.program === program && current.devices === devices
				: cameras.length === 0
		) {
			return;
		}
		const previous = this.cameras;
		this.cameras = undefined;
		this.cameraNotice = null;
		if (program && cameras.length > 0) {
			this.cameras = {
				program,
				devices,
				release: program.useCameras((notice) => {
					this.cameraNotice = notice
						? { title: notice.title, message: notice.message }
						: null;
				}),
			};
		}
		previous?.release();
	}

	/** Whether the plan reads the pointer (the Cursor or a finger), which an export can choose touch handling for. */
	readsPointer(): boolean {
		return (
			this.program?.liveNames.some(
				(name) => name.startsWith("cursor.") || name.startsWith("touch."),
			) ?? false
		);
	}

	/**
	 * Starts the devices `program`'s live values come from, or stops them when it reads none, and
	 * has it read them. A frame drawn twice, or by another plan, sees the values of the one the
	 * player advanced to.
	 */
	private syncInputs(program: CompiledPlan | undefined) {
		// A recording plays in place of the devices: none is listened to.
		if (this.replay) {
			program?.setLiveSource(this.replay.inputs.source);
			return;
		}
		const names = program?.liveNames ?? [];
		const current = this.inputs;
		if (
			current?.names.length === names.length &&
			current.names.every((name, i) => name === names[i])
		) {
			program?.setLiveSource(this.liveSource());
			return;
		}
		current?.devices.stop();
		this.inputs = undefined;
		if (!program) return;
		const devices = startLiveInputs(names, {
			canvas: () => {
				const area =
					this.activeArea === null ? undefined : this.areaCanvases.get(this.activeArea);
				return (
					area ??
					this.areaCanvases.values().next().value ??
					this.targets.keys().next().value
				);
			},
			// Playing, the next frame shows the change; paused, it is drawn once more, at the same
			// time and with no delta: a simulation repeats its step from the state before it.
			changed: () => {
				if (!this.player.playing) this.player.invalidate();
			},
			// A gamepad is looked at while paused, at the display's rate: nothing else tells that a
			// stick moved.
			pollPaused: true,
			notice: (notice) => {
				this.inputNotice = notice ?? null;
			},
		});
		if (devices) this.inputs = { names, devices };
		program.setLiveSource(this.liveSource());
	}

	/** What the plan shown reads its live values from: the recording playing, else the devices. */
	private liveSource(): LiveValueSource | undefined {
		if (this.replay) return this.replay.inputs.source;
		// A recording is of the values rounded as it keeps them, so playing it back draws the same.
		return this.recorder
			? this.recorder.values.source(this.inputs?.devices.source)
			: this.inputs?.devices.source;
	}

	/**
	 * Records the frame at `time` while a recording is being made. A frame drawn again at the
	 * time it was (paused) adds nothing; one stepped to, paused, does.
	 */
	private record(program: CompiledPlan | undefined, time: number) {
		const recorder = this.recorder;
		if (!recorder || !program) return;
		recorder.values.record(time, program.liveNames, this.liveSource());
		this.recordingSeconds = recorder.values.seconds;
		const cameras = this.renderer?.media.cameras;
		if (!cameras) return;
		for (const device of program.cameras) {
			const picture = cameras.picture(device);
			if (picture) recorder.pictures.add(device, picture, time);
		}
	}

	/**
	 * Whether this playing frame's GPU time is measured: every few frames, and
	 * at least twice a second, since the meter shows a mean over each second.
	 * Paused frames are never measured.
	 */
	private timesGpu(): boolean {
		if (!this.player.playing) return false;
		const now = performance.now();
		this.framesSinceTimed += 1;
		if (
			this.framesSinceTimed < GPU_TIMED_EVERY_FRAMES &&
			now - this.lastTimedAt < GPU_TIMED_EVERY_MS
		)
			return false;
		this.framesSinceTimed = 0;
		this.lastTimedAt = now;
		return true;
	}

	/**
	 * Measure the display's refresh rate. Playback holds animation frames back
	 * when the GPU falls behind, so a measure taken while playing only stands
	 * until one taken while paused (e.g. when the window moved to another display).
	 */
	private measureRefreshRate() {
		if (this.measuringRefreshRate) {
			this.remeasureRefreshRate = true;
			return;
		}
		this.measuringRefreshRate = true;
		const playing = this.player.playing;
		const playStarts = this.playStarts;
		void measureRefreshRate().then((rate) => {
			this.measuringRefreshRate = false;
			if (this.destroyed) return;
			const played = playing || this.player.playing || this.playStarts !== playStarts;
			if (!played || this.refreshRate === undefined) this.refreshRate = rate;
			if (this.remeasureRefreshRate) {
				this.remeasureRefreshRate = false;
				this.measureRefreshRate();
			}
		});
	}

	/** Starts or stops the audio at the clock's time, and tells the analysis the output's delay. */
	private syncAudio() {
		const playing = this.player.playing;
		this.audio.latency = playing ? this.audioOutput.latency : 0;
		this.updateLiveRedraw();
		void this.audioOutput.sync(
			this.player.now.time,
			playing,
			this.audioSources.map((source) => source.file),
		);
	}

	private syncPlayback() {
		if (this.playing && !this.player.playing) {
			this.measureRefreshRate();
			// Pausing draws the frame again, which has the devices start to watch what a pause misses.
			if (this.inputs) this.player.invalidate();
		}
		if (!this.playing && this.player.playing) this.playStarts += 1;
		this.playing = this.player.playing;
		const { time, frame } = this.player.now;
		this.time = time;
		this.frame = frame;
		this.frameRate = this.player.meter.rate;
	}
}

export const [getPreview, setPreview] = createContext<Preview>();
