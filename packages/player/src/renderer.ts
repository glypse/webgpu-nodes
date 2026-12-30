import type { ColorSpace, TextureFormat, UniformValue } from "$core";

import type {
	Backend,
	BlockStore,
	ComputeShader,
	DeviceLost,
	DirectShader,
	FrameTiming,
	PresentOptions,
	Shader,
	Surface,
	Texture,
} from "./backend";
import type {
	BlockSource,
	FrameInputs,
	LiveValueSource,
	MediaInfo,
	MediaSample,
	PlayerCore,
	Presentation,
	Tracker,
	TrackerFrame,
	UniformEntry,
} from "./core";
import { Executor, type ProgramSlot, recordedFrame } from "./executor";
import type { ExportedCompute, ExportedNode, ExportedShader } from "./exported";
import { FORMATS } from "./generated/commands";
import type { CameraNotice } from "./live/camera";
import { cameraOf, MediaLibrary } from "./media";

/** The format programs draw into: linear, and wide enough for colours outside sRGB. */
const LINEAR_FORMAT: TextureFormat = "rgba16float";
/**
 * What a pass writes when it draws the frame: the plan's `PLAN_TARGET` in the
 * core's plan types, which this package imports as types only.
 */
const TARGET_WRITE = "target";
/**
 * Compiled shaders kept, for an edit to recompile only the programs it changes and for
 * switching between documents. A plan alone has dozens of programs, and fewer entries than
 * that would miss on every one.
 */
const PIPELINE_CACHE_SIZE = 128;
/**
 * Past this, the browser notices finished work on a slow timer (Firefox:
 * about 100 ms) unless frames keep being presented, so waiting for each frame
 * before drawing the next leaves the GPU idle most of the time.
 */
const SLOW_COMPLETION_MS = 20;
/**
 * Frames in flight where finishing is noticed late. Firefox stops the page
 * from queuing more than this itself, so it's as deep as the queue gets.
 */
const SLOW_COMPLETION_FRAMES_IN_FLIGHT = 3;
/** Samples of how late finishing is noticed: one alone depends on where the timer is. */
const COMPLETION_SAMPLES = 5;
/**
 * Frames drawn only to step simulations are waited on in batches taking about
 * this many times the time finishing takes to be noticed, so waiting is a
 * small share of drawing, and at least `MIN_SIMULATE_BATCH_MS`.
 */
const SIMULATE_BATCH_LATENCIES = 3;
const MIN_SIMULATE_BATCH_MS = 50;

export type Size = { width: number; height: number };

/**
 * What a frame's draw did: the number it was recorded under, which counts the
 * frames that drew, and whether any work was submitted for it.
 */
export type Drawn = { record: number; submitted: boolean };

/** What a plan is compiled from: the render plan's passes, resources and uniforms, and its player core. */
export type PlanInput = {
	passes: readonly ExportedNode[];
	/** The editor's plans also list resources the renderer makes nothing for, such as media. */
	resources: readonly { id: string; kind: string; format?: TextureFormat }[];
	uniforms: Readonly<Record<string, UniformValue>>;
	player: PlayerCore;
	/**
	 * The media source each asset reads, by the asset's name, when a renderer
	 * is shared by plans whose asset names can clash. Defaults to the name.
	 */
	sources?: Readonly<Record<string, string>>;
};

/** A plan to compile, whose sources may still be loading: its programs compile meanwhile. */
export type CompileInput = Omit<PlanInput, "sources"> & {
	sources?: Readonly<Record<string, string>> | Promise<Readonly<Record<string, string>>>;
};

type ExportedPass = Extract<ExportedNode, { kind: "render" | "compute" }>;

/** The passes in the order they run, which is the order the core numbers them in. */
function passesInOrder(nodes: readonly ExportedNode[]): ExportedPass[] {
	return nodes.flatMap((node) => {
		if (node.kind === "copy") return [];
		return node.kind === "loop"
			? [
					...passesInOrder(node.start),
					...passesInOrder(node.body),
					...passesInOrder(node.next),
				]
			: [node];
	});
}

/** Uniform values as the core takes them: each name with its components. */
export function uniformEntries(values: Readonly<Record<string, UniformValue>>): UniformEntry[] {
	return Object.entries(values).map(([name, value]) => [
		name,
		typeof value === "number" ? [value] : [...value],
	]);
}

/**
 * A compiled plan: its player core, which records each frame's commands, and
 * the executor carrying them out with the plan's programs on the backend.
 * A fork shares the shaders but has its own core and program instances, so an
 * export steps its own simulations while the preview keeps its own.
 */
/** The devices of the cameras among `pictures`, each once, in order. */
function cameraDevices(pictures: readonly string[]): string[] {
	const devices = new Set<string>();
	for (const picture of pictures) {
		const camera = cameraOf(picture);
		if (camera) devices.add(camera.device);
	}
	return [...devices];
}

export class CompiledPlan {
	private core: PlayerCore;
	private plan: PlanInput;
	private programs: ProgramSlot[];
	private blocks: BlockStore;
	private executor: Executor;
	/** The media source of each of the core's assets, by index. */
	private sources: readonly string[];
	private sentMedia: (MediaInfo | undefined)[] = [];
	private sentVersions: number[] = [];
	private sentSamples: (readonly MediaSample[] | undefined)[] = [];
	private drawAll = false;
	private alias = true;
	/**
	 * Frames that drew, recorded by number, and the latest of them submitted. A
	 * frame that only requests media draws nothing, so it isn't numbered.
	 */
	private recordCount = 0;
	private submitted = 0;
	private blockSource: BlockSource | undefined;
	private liveSource: LiveValueSource | undefined;
	/** The block values the core was last given, by `feedBlocks`; a new core starts with none. */
	private fed: { holds?: Float64Array; arrays?: Float32Array; live?: Float64Array } = {};
	private targetFormat: TextureFormat | undefined;

	/** Whether the plan keeps state between frames, which drawing it then needs. */
	readonly simulates: boolean;
	/**
	 * Whether the core draws the plan's last pass directly into a canvas: set by `compile`
	 * with its `direct` option, when the core accepts the plan.
	 */
	private readonly directing: boolean;

	/**
	 * The cameras the plan's Webcam nodes read, each device once (the default camera is the empty
	 * name): none for a plan that reads none.
	 */
	get drawnCameras(): string[] {
		return cameraDevices(this.sources);
	}

	/**
	 * The cameras the plan leases: those its Webcam nodes read and those its trackers track, each
	 * device once. A tracked camera is leased here too, so a refusal is told whether or not a node
	 * draws it.
	 */
	get cameras(): string[] {
		return cameraDevices([...this.sources, ...this.trackers.map((tracker) => tracker.source)]);
	}

	/**
	 * Opens the plan's cameras, which is when the browser asks permission, until the returned
	 * function is called, which can leave the last picture shown (`MediaLibrary.useCameras`). A
	 * plan that reads none opens nothing and loads no camera code.
	 */
	useCameras(
		onNotice?: (notice: CameraNotice | undefined) => void,
	): (keepPicture?: boolean) => void {
		return this.renderer.media.useCameras(this.cameras, onNotice);
	}

	/** The number of the latest frame recorded that drew; its pixels are what the plan's targets hold. */
	get recorded(): number {
		return this.recordCount;
	}

	constructor(
		private renderer: Renderer,
		private shaders: readonly (Shader | ComputeShader)[],
		plan: PlanInput,
		private scope: number,
		directing: boolean,
	) {
		this.plan = plan;
		this.core = plan.player;
		this.sources = sourcesOf(plan);
		this.simulates = plan.resources.some((r) => r.kind === "state");
		this.directing = directing;
		const directIndex = directWriterOf(plan.passes);
		this.programs = shaders.map((shader, index) => ({
			instance: renderer.backend.instantiate(shader),
			frameSize: shader.program.frame.size,
			valuesSize: shader.program.frameValues.size,
			...(shader.kind === "render"
				? { linked: () => shader.linked(), ready: () => shader.ready() }
				: {}),
			...(index === directIndex && shader.kind === "render"
				? {
						direct: (options: PresentOptions) => renderer.directOf(shader, options),
						directNow: (options: PresentOptions) => renderer.directNow(shader, options),
					}
				: {}),
		}));
		this.blocks = renderer.backend.createBlocks();
		this.executor = this.newExecutor();
	}

	private newExecutor(): Executor {
		const { backend, media } = this.renderer;
		return new Executor(
			backend,
			this.programs,
			this.sources,
			media,
			String(this.scope),
			(index) => this.renderer.surface(index),
			this.blocks,
		);
	}

	setUniforms(values: Readonly<Record<string, UniformValue>>) {
		this.core.setUniforms(uniformEntries(values), false);
	}

	/** Change the uniforms `changes` names, keeping the others. */
	updateUniforms(changes: Readonly<Record<string, UniformValue>>) {
		this.core.setUniforms(uniformEntries(changes), true);
	}

	/**
	 * Feeds the plan's Block to Frame values and block arrays from `source` on
	 * every frame drawn, or none with `undefined`.
	 */
	setBlockSource(source: BlockSource | undefined) {
		this.blockSource = source;
	}

	/**
	 * Feeds the plan's live values from `source` on every frame drawn, or none with `undefined`:
	 * every value is then its default. A plan that reads none lists no `liveNames`, and the
	 * source is never asked.
	 */
	setLiveSource(source: LiveValueSource | undefined) {
		this.liveSource = source;
	}

	/** The trackers the plan reads: what a host's tracking has to run for it, none for most plans. */
	get trackers(): readonly Tracker[] {
		return this.core.trackers;
	}

	/**
	 * Gives one person's one set of a tracker `trackers` lists, once a frame: `set` is a
	 * `trackingSets` value and `values` its points, `TRACKING_STRIDE` numbers each (the expressions
	 * one each), or empty when the person isn't seen. It fills both the values and the buffers the
	 * plan reads. Does nothing for a plan with no trackers.
	 */
	setTracking(tracker: number, person: number, set: number, values: Float32Array) {
		if (tracker >= this.core.trackers.length) return;
		this.core.setTracking(tracker, person, set, values);
	}

	/**
	 * A tracker's smoothing, from 0 to 1, for the last frame drawn: how much of its last points
	 * the host keeps. NaN before the first frame, and for a tracker `trackers` doesn't list.
	 */
	trackerSmoothing(tracker: number): number {
		return this.core.trackerSmoothing(tracker);
	}

	/**
	 * Each tracker's video seconds and smoothing for a frame with `frame`'s inputs, in the order of
	 * `trackers` (`TrackerFrame`). It records nothing: the frame drawn with the same inputs is the
	 * same as without the call.
	 */
	trackerSeconds(frame: FrameInputs): readonly TrackerFrame[] {
		// A tracker's seconds need the durations the core is given, and a new plan's core has none
		// until they are sent: they go before the frame is read, as the draw sends them.
		this.sendMedia();
		return this.core.trackerSeconds(frame);
	}

	/** The live values the plan reads, by name: what a host has to measure for it. */
	get liveNames(): readonly string[] {
		return this.core.liveNames;
	}

	/**
	 * The live values the plan reads now, in the order of `liveNames`: what the host gave, or the
	 * defaults. A tracked point keeps the value it has while the host gives none.
	 */
	liveValues(): Float64Array {
		return this.core.liveValues();
	}

	/** Draw into `format` from now on (the frame's target), instead of linear. */
	setTargetFormat(format: TextureFormat) {
		this.targetFormat = format;
		this.core.setTargetFormat(formatIndex(format));
	}

	/** Whether the core draws the plan's last pass directly into a canvas (see `Renderer.compile`). */
	get direct(): boolean {
		return this.directing;
	}

	/**
	 * Take what a newer plan of the same code changes: its core, with its
	 * uniforms and frame values. The programs stay, as the code is the same.
	 */
	update(plan: PlanInput) {
		this.executor.reset();
		this.core.destroy();
		this.fed = {};
		// What was drawn is gone, so no canvas shows the plan's latest frame any more.
		this.recordCount += 1;
		this.plan = plan;
		this.core = plan.player;
		this.sentMedia = [];
		this.sentVersions = [];
		this.sentSamples = [];
		this.core.setDrawAll(this.drawAll);
		this.core.setAlias(this.alias);
		this.sources = sourcesOf(plan);
		this.executor = this.newExecutor();
		if (this.targetFormat) this.core.setTargetFormat(formatIndex(this.targetFormat));
		if (this.directing) this.core.setDirect(true);
	}

	/**
	 * Run every pass on every frame, rather than only those whose results have
	 * changed and are read: for timing passes.
	 */
	setDrawAll(drawAll: boolean) {
		this.drawAll = drawAll;
		this.core.setDrawAll(drawAll);
	}

	/**
	 * Draw the passes that only copy a loop's result, rather than handing its texture over:
	 * for tests that compare the pictures of the two.
	 */
	setAlias(alias: boolean) {
		this.alias = alias;
		this.core.setAlias(alias);
	}

	/** Gives the core each source's version, samples and size, where they changed since they were given. */
	private sendMedia() {
		const { media } = this.renderer;
		this.sources.forEach((source, i) => {
			const version = media.version(source);
			if (this.sentVersions[i] !== version) {
				this.core.setMediaVersion(i, version);
				this.sentVersions[i] = version;
			}
			const samples = media.samples(source);
			if (!sameSamples(this.sentSamples[i], samples)) {
				this.core.setMediaSamples(i, samples);
				this.sentSamples[i] = samples;
			}
			const info = media.info(source);
			if (!info || sameInfo(this.sentMedia[i], info)) return;
			this.core.setMedia(i, info);
			this.sentMedia[i] = info;
		});
	}

	/** A copy of the plan with its own player core, state and programs; destroy it when done. */
	fork(): CompiledPlan {
		const forked = new CompiledPlan(
			this.renderer,
			this.shaders,
			{ ...this.plan, player: this.core.fork() },
			this.renderer.nextScope(),
			this.directing,
		);
		if (this.directing) forked.core.setDirect(true);
		if (this.targetFormat) forked.setTargetFormat(this.targetFormat);
		forked.setBlockSource(this.blockSource);
		forked.setLiveSource(this.liveSource);
		forked.setDrawAll(this.drawAll);
		forked.setAlias(this.alias);
		return forked;
	}

	/**
	 * Records one frame of `size` into `presentation` and submits it, unless the
	 * frame only requests media. Media is decoded before the draws that read it
	 * when `exact`; otherwise the last frame decoded stands in.
	 */
	async draw(
		frame: FrameInputs,
		{
			size,
			colour,
			presentation,
			exact = false,
			timing,
		}: {
			size: Size;
			colour: ColorSpace;
			presentation: Presentation;
			exact?: boolean;
			timing?: FrameTiming;
		},
	): Promise<Drawn> {
		const { backend, media } = this.renderer;
		this.core.setCanvas(
			size.width,
			size.height,
			backend.maxTextureDimension,
			backend.blockAlignment,
		);
		const known = () => this.sources.map((source) => media.info(source) !== undefined);
		let current = presentation;
		for (;;) {
			const before = known();
			this.sendMedia();
			this.feedBlocks(frame);
			this.feedLive();
			this.core.frame(frame, { colour, presentation: current, exact });
			const recorded = recordedFrame(this.core.commands());
			const record = recorded.draws ? ++this.recordCount : this.recordCount;
			const encoder = recorded.draws ? backend.createEncoder(timing) : undefined;
			try {
				await this.executor.run(recorded, encoder);
			} catch (error) {
				encoder?.discard();
				this.core.invalidate();
				throw error;
			}
			// An exact draw waits for media the frame's time depends on, which the
			// library learns the size and duration of only by opening it. The frame
			// recorded before that used the wrong duration, so it's recorded again,
			// with the textures it made dropped and made anew: no canvas holds them.
			const learned = exact && known().some((has, i) => has && !before[i]);
			if (!learned) {
				if (!encoder) return { record, submitted: false };
				backend.submit(encoder);
				// A frame recorded after this one and submitted before it left passes
				// out as drawn already, and this one has now drawn over its results.
				if (record < this.submitted) this.core.invalidate();
				else this.submitted = record;
				return { record, submitted: true };
			}
			encoder?.discard();
			this.executor.reset();
			this.core.lost();
			this.recordCount += 1;
			current = unheld(current);
		}
	}

	/**
	 * Gives the core the block values of this frame. The core keeps the last values it was
	 * given, so a frame whose values are the ones it has (no block is new) isn't sent again.
	 */
	private feedBlocks(frame: FrameInputs) {
		const source = this.blockSource;
		if (!source) return;
		const { core } = this;
		// A plan with no block nodes or arrays has nothing to send, so the core isn't called.
		if (core.blockNodes.length > 0) {
			const holds = Float64Array.from(core.blockNodes, (node) =>
				source.hold(node, frame.time, frame.delta),
			);
			if (!sameValues(holds, this.fed.holds)) {
				core.setBlocks(holds);
				this.fed.holds = holds;
			}
		}
		if (core.arrays.length > 0) {
			const parts = core.arrays.map(
				({ node, handle, length }) =>
					source.arrayAt(node, handle, frame.time) ?? new Float32Array(length),
			);
			const values = new Float32Array(parts.reduce((total, part) => total + part.length, 0));
			let at = 0;
			for (const part of parts) {
				values.set(part, at);
				at += part.length;
			}
			if (!sameValues(values, this.fed.arrays)) {
				core.setArrays(values);
				this.fed.arrays = values;
			}
		}
	}

	/** Gives the core the live values of this frame, when they differ from the ones it has. */
	private feedLive() {
		const { core } = this;
		if (core.liveNames.length === 0) return;
		const source = this.liveSource;
		const values = Float64Array.from(core.liveNames, (name) => source?.(name) ?? Number.NaN);
		if (sameValues(values, this.fed.live)) return;
		core.setLive(values);
		this.fed.live = values;
	}

	/** The texture the last frame was drawn into. */
	target(): Texture {
		return this.executor.texture(this.core.target());
	}

	/** The texture the last frame was presented to with `readback`. */
	readback(): Texture | undefined {
		return this.executor.readback();
	}

	destroy() {
		this.executor.reset();
		for (const slot of this.programs) slot.instance.destroy();
		this.blocks.destroy();
		this.core.destroy();
	}
}

/** A presentation that presents the frame even where the surface holds it. */
function unheld(presentation: Presentation): Presentation {
	return presentation.to === "surface" ? { ...presentation, held: false } : presentation;
}

/** The media source of each of a plan's assets, in the core's asset order. */
function sourcesOf(plan: PlanInput): string[] {
	return plan.player.assets.map((name) => plan.sources?.[name] ?? name);
}

/** Whether two value arrays hold the same numbers, in order. */
function sameValues(a: ArrayLike<number>, b: ArrayLike<number> | undefined): boolean {
	if (b?.length !== a.length) return false;
	for (let i = 0; i < a.length; i++) if (!Object.is(a[i], b[i])) return false;
	return true;
}

/** Whether two media infos are the same, so the core needn't hear of it again. */
function sameInfo(a: MediaInfo | undefined, b: MediaInfo): boolean {
	return a?.width === b.width && a.height === b.height && a.duration === b.duration;
}

/** Whether two lists of a video's samples are the same, so the core needn't hear of them again. */
function sameSamples(a: readonly MediaSample[] | undefined, b: readonly MediaSample[]): boolean {
	return a?.length === b.length && a.every((sample, i) => sameSample(sample, b[i]));
}

function sameSample(a: MediaSample, b: MediaSample | undefined): boolean {
	return b?.id === a.id && b.start === a.start && b.end === a.end;
}

/** A texture's index in the core's format numbering. */
function formatIndex(format: TextureFormat): number {
	const index = FORMATS.indexOf(format);
	if (index < 0) throw new Error(`Unknown format ${format}.`);
	return index;
}

/**
 * Compiles plans for a backend, and draws them. The media library and the
 * compiled shaders are shared by the plans a renderer compiles.
 */
/** The index, in pass order, of the pass that draws the frame, when the plan has exactly one. */
function directWriterOf(nodes: readonly ExportedNode[]): number | undefined {
	const writers = passesInOrder(nodes).flatMap((decl, index) =>
		decl.kind === "render" && decl.writes.includes(TARGET_WRITE) ? [index] : [],
	);
	return writers.length === 1 ? writers[0] : undefined;
}

/** How a plan compiles: with the direct variant of its last pass, for a canvas encoded as `direct` says. */
export type CompileOptions = {
	direct?: PresentOptions;
};

/**
 * What tells a program's code apart from another's: its WGSL, or, for a program with
 * no WGSL (WebGL 2 alone), its GLSL.
 */
function sourceOf(program: { readonly code?: string; readonly glsl?: unknown }): string {
	return program.code ?? JSON.stringify(program.glsl ?? null);
}

/** The key of `shader`'s direct variant for `options`. */
function directKeyOf(shader: Shader, options: PresentOptions): string {
	const { program } = shader;
	return `direct|${options.colorSpace}|${String(options.premultiply)}|${program.vertexEntry}|${sourceOf(program)}`;
}

export class Renderer {
	/** The images and videos programs read. */
	readonly media: MediaLibrary;
	private pipelines = new Map<string, Promise<Shader | ComputeShader | DirectShader>>();
	/** The direct variants that have been compiled, by key, for lookups that don't wait. */
	private directValues = new Map<string, DirectShader>();
	private surfaces: (Surface | undefined)[] = [];
	private scopes = 0;

	/**
	 * Told what the GPU refused that nothing else was watching for, e.g. being
	 * out of memory, and media that can't be used. `source` is the media source
	 * the message is about, when it is about one.
	 */
	onError: (message: string, source?: string) => void = () => undefined;

	/**
	 * Frames to let the GPU work on before waiting for the oldest to finish,
	 * once measured; one until then. More let a program too heavy for the
	 * display lag the page further, so it's only more than one where waiting
	 * on one stalls.
	 */
	get framesInFlight(): Promise<number> {
		this.frames ??= this.completionLatency.then((latency) =>
			latency > SLOW_COMPLETION_MS ? SLOW_COMPLETION_FRAMES_IN_FLIGHT : 1,
		);
		return this.frames;
	}
	private frames: Promise<number> | undefined;
	private latency: Promise<number> | undefined;

	/**
	 * Milliseconds between submitting work and being told it's done, at the least. Measured on
	 * first use, so a renderer that draws nothing submits nothing.
	 */
	private get completionLatency(): Promise<number> {
		this.latency ??= completionLatency(this.backend).catch(() => 0);
		return this.latency;
	}

	constructor(readonly backend: Backend) {
		backend.onError = (message) => {
			this.onError(message);
		};
		this.media = new MediaLibrary(backend);
		this.media.onError = (message, source) => {
			this.onError(message, source);
		};
	}

	/** Times the programs' passes, when the backend can. */
	get timer() {
		return this.backend.timer;
	}

	/** Resolves when the device is lost (e.g. a driver reset); create a new renderer then. */
	get lost(): Promise<DeviceLost> {
		return this.backend.lost;
	}

	/**
	 * Compile a plan's programs; throws a `ProgramError` when one doesn't compile. The plan's sources
	 * may still be loading: the programs compile meanwhile, and the plan waits for the sources first, so
	 * a failed asset is raised before a failed program, as when the assets came first.
	 *
	 * With `options.direct`, the core is asked to draw the last pass straight into a canvas (its
	 * `setDirect`), and the plan is direct when it accepts. Then the last pass's direct variant compiles
	 * here too, beside the others, and its plain program links only when a frame draws it (a readback,
	 * say). Otherwise, or when the variant doesn't compile, every program links here, as before; a
	 * variant that doesn't compile falls back to the plain program, so the error is the program's own.
	 */
	async compile(input: CompileInput, options: CompileOptions = {}): Promise<CompiledPlan> {
		const resources = new Map(input.resources.map((r) => [r.id, r]));
		const formatOf = (id: string): TextureFormat => {
			return resources.get(id)?.format ?? LINEAR_FORMAT;
		};
		const passes = passesInOrder(input.passes);
		const writer = options.direct === undefined ? undefined : directWriterOf(input.passes);
		const writing = writer === undefined ? undefined : passes[writer];
		// The core decides first: what's linked here depends on whether it draws directly.
		const asked =
			options.direct !== undefined &&
			writing?.kind === "render" &&
			this.backend.directable(writing.program) &&
			input.player.setDirect(true);
		if (options.direct !== undefined && !asked) input.player.setDirect(false);
		let writerDirect: Promise<boolean> | undefined;
		const shaders = Promise.all(
			passes.map(async (decl, index) => {
				if (decl.kind === "compute") return this.computeShaderOf(decl.program);
				const shader = await this.shaderOf(decl.program, decl.writes.map(formatOf));
				if (asked && index === writer && options.direct !== undefined) {
					writerDirect = this.directOf(shader, options.direct).then(
						() => true,
						async () => {
							await shader.ready();
							return false;
						},
					);
					writerDirect.catch(() => undefined);
				} else {
					await shader.ready();
				}
				return shader;
			}),
		);
		// Raised below, once the sources are in; until then a failure here must not be unhandled.
		shaders.catch(() => undefined);
		const sources = await input.sources;
		const compiled = await shaders;
		const directing = writerDirect === undefined ? false : await writerDirect;
		if (asked && !directing) input.player.setDirect(false);
		return new CompiledPlan(this, compiled, { ...input, sources }, this.nextScope(), directing);
	}

	/** Makes a canvas surface, presented to by its index from now on. */
	addSurface(surface: Surface): number {
		const free = this.surfaces.indexOf(undefined);
		if (free >= 0) {
			this.surfaces[free] = surface;
			return free;
		}
		this.surfaces.push(surface);
		return this.surfaces.length - 1;
	}

	removeSurface(index: number) {
		this.surfaces[index] = undefined;
	}

	/** The surface at `index`, as the core's present commands name it. */
	surface(index: number): Surface {
		const surface = this.surfaces[index];
		if (!surface) throw new Error(`No surface ${String(index)} to present to.`);
		return surface;
	}

	/**
	 * Draw `frames` at `size` without reading them back, only to step `state`'s
	 * simulations: for the frames before an export's first.
	 */
	async simulate(
		state: CompiledPlan,
		frames: Iterable<FrameInputs>,
		size: Size,
		signal?: AbortSignal,
	) {
		const latency = await this.completionLatency;
		const target = Math.max(MIN_SIMULATE_BATCH_MS, SIMULATE_BATCH_LATENCIES * latency);
		// Batches start at a frame and double while they take less than the
		// target, halving past twice that, so the queue stays as short as it can.
		let batch = 1;
		let queued = 0;
		let start = performance.now();
		for (const frame of frames) {
			signal?.throwIfAborted();
			await state.draw(frame, {
				size,
				colour: "srgb",
				presentation: { to: "none" },
				exact: true,
			});
			if (++queued < batch) continue;
			await this.backend.done();
			const elapsed = performance.now() - start;
			if (elapsed < target) batch *= 2;
			else if (elapsed > target * 2) batch = Math.max(1, Math.floor(batch / 2));
			queued = 0;
			start = performance.now();
		}
		await this.backend.done();
	}

	destroy() {
		this.media.destroy();
		this.backend.destroy();
	}

	nextScope(): number {
		return this.scopes++;
	}

	/** A compiled shader for `program`, drawing into textures of `formats`. */
	private shaderOf(program: ExportedShader, formats: readonly TextureFormat[]): Promise<Shader> {
		// The same code may read textures of other formats, bound as other sample types.
		const sampled = program.textures.map((t) => t.sampleType);
		const key = `${program.vertexEntry}|${program.fragmentEntry}|${formats.join(",")}|${sampled.join(",")}|${sourceOf(program)}`;
		// A throw from `prepare` becomes a rejection, as a failed compile does.
		return this.cached(key, () =>
			Promise.resolve().then(() => this.backend.prepare(program, formats)),
		);
	}

	/** A compiled compute shader for `program`. */
	private computeShaderOf(program: ExportedCompute): Promise<ComputeShader> {
		const formats = program.storage.map((s) => s.format);
		const sampled = program.textures.map((t) => t.sampleType);
		const key = `compute|${program.entry}|${formats.join(",")}|${sampled.join(",")}|${sourceOf(program)}`;
		return this.cached(key, () => this.backend.compileCompute(program));
	}

	/** The direct variant of `shader` for a canvas encoded as `options` says, compiled once. */
	directOf(shader: Shader, options: PresentOptions): Promise<DirectShader> {
		const key = directKeyOf(shader, options);
		const direct = this.cached(key, () => this.backend.compileDirect(shader, options));
		direct.then(
			// Only while the pipeline under the key is still this one: an evicted key's variant stays out.
			(variant) => {
				if (this.pipelines.get(key) === direct) this.directValues.set(key, variant);
			},
			() => undefined,
		);
		return direct;
	}

	/** The direct variant of `shader` for `options`, if it has been compiled already: without waiting. */
	directNow(shader: Shader, options: PresentOptions): DirectShader | undefined {
		return this.directValues.get(directKeyOf(shader, options));
	}

	private cached<S extends Shader | ComputeShader | DirectShader>(
		key: string,
		compile: () => Promise<S>,
	): Promise<S> {
		const cachedShader = this.pipelines.get(key);
		if (cachedShader) {
			// Most recently used last, so eviction drops the least recently used.
			this.pipelines.delete(key);
			this.pipelines.set(key, cachedShader);
			return cachedShader as Promise<S>;
		}
		const compiled = compile();
		this.pipelines.set(key, compiled);
		// A failed compile isn't worth keeping.
		compiled.catch(() => {
			if (this.pipelines.get(key) === compiled) this.drop(key);
		});
		for (const old of this.pipelines.keys()) {
			if (this.pipelines.size <= PIPELINE_CACHE_SIZE) break;
			this.drop(old);
		}
		return compiled;
	}

	/** Forgets a key's pipeline, and the direct variant compiled under it. */
	private drop(key: string) {
		this.pipelines.delete(key);
		this.directValues.delete(key);
	}
}

/**
 * Draw one frame at `size` and read its pixels back: straight-alpha RGBA,
 * 8 bits per channel, encoded in `colour`.
 */
export async function readPixels(
	renderer: Renderer,
	plan: CompiledPlan,
	frame: FrameInputs,
	size: Size,
	colour: ColorSpace,
): Promise<Uint8ClampedArray<ArrayBuffer>> {
	await plan.draw(frame, {
		size,
		colour,
		presentation: { to: "readback" },
		exact: true,
	});
	const texture = plan.readback();
	if (!texture) throw new Error("The frame wasn't presented to be read back.");
	return renderer.backend.readPixels(texture);
}

/** Median milliseconds between submitting no work and being told it's done. */
async function completionLatency(backend: Backend): Promise<number> {
	const samples: number[] = [];
	for (let i = 0; i < COMPLETION_SAMPLES; i++) {
		const start = performance.now();
		backend.submit(backend.createEncoder());
		await backend.done();
		samples.push(performance.now() - start);
	}
	samples.sort((a, b) => a - b);
	return samples[Math.floor(samples.length / 2)] ?? 0;
}
