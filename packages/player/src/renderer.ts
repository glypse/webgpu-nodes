import type {
	ColorSpace,
	FrameEnv,
	FrameProgram,
	FrameValues,
	RenderPlan,
	ResourceDecl,
	ShaderProgram,
	TextureFormat,
	TextureSource,
	UniformValue,
} from "$core";

import type { Backend, DeviceLost, Encoder, Shader, Texture } from "./backend";
import type { FrameValuesSource } from "./frame-values";
import { DependencyCache } from "./loops";
import { MediaLibrary, type TextureOf } from "./media";
import { mipLevelCount, planPasses } from "./plan-helpers";
import { PlanWalk } from "./plan-walk";
import { CompiledProgram } from "./program";
import type { SimulationState } from "./simulation";
import { TexturePool } from "./texture-pool";

/** The values a program reads per frame. */
export type FrameInputs = {
	/** Seconds since the start. */
	time: number;
	/** Seconds since the previous frame. */
	delta: number;
	/** Index of the frame since the start. */
	frame: number;
};

export type Size = { width: number; height: number };

/** A render plan whose frame program is `F`: the core's handle in the editor, an export's emitted module. */
export type PlanOf<F = FrameProgram> = Omit<RenderPlan, "frame"> & { frame: F };

/** The format programs draw into: linear, and wide enough for colours outside sRGB. */
export const LINEAR_FORMAT: TextureFormat = "rgba16float";
const READBACK_FORMAT: TextureFormat = "rgba8unorm";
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

type MediaSource = Extract<TextureSource, { kind: "media" }>;

/** The media resources of a plan. Media only sized by frame values has to be decoded too, to know its size. */
function mediaSourcesOf(resources: readonly ResourceDecl[]): MediaSource[] {
	return resources.flatMap((r): MediaSource[] =>
		r.kind === "media"
			? [
					{
						kind: "media",
						id: r.id,
						asset: r.asset,
						...(r.video ? { video: r.video } : {}),
					},
				]
			: [],
	);
}

/**
 * A compiled `RenderPlan`: its passes in order, each drawing textures of its
 * own (kept while their size and format stay the same) or of the
 * simulations' state, but the last, which draws the frame. A loop's passes
 * are drawn once for each iteration, into textures borrowed for it.
 *
 * Encoding a plan records its draws in slots of its programs' buffers, which
 * are written when it's done, so a plan is submitted before it's encoded again.
 */
export class CompiledPlan<F = FrameProgram> {
	private transients = new Map<string, Texture>();
	private resources: ReadonlyMap<string, ResourceDecl>;
	/** The media the plan reads, as `prepare` asks for it: fixed for as long as the plan is. */
	private mediaSources: readonly MediaSource[];
	private frameProgram: F;
	private dependencies: DependencyCache<F>;
	private uniforms: Readonly<Record<string, UniformValue>>;
	private programs: Map<string, CompiledProgram>;
	private pool: TexturePool<Texture>;

	constructor(
		private backend: Backend,
		public plan: PlanOf<F>,
		programs: readonly CompiledProgram[],
		private media: MediaLibrary,
		private frameValues: FrameValuesSource<F>,
	) {
		this.resources = new Map(plan.resources.map((r) => [r.id, r]));
		this.mediaSources = mediaSourcesOf(plan.resources);
		this.frameProgram = plan.frame;
		this.dependencies = new DependencyCache(frameValues, plan.frame);
		this.uniforms = plan.uniforms;
		this.programs = programsById(plan, programs);
		this.pool = new TexturePool((spec) => backend.createTexture(spec));
	}

	/** Whether the plan keeps state between frames, which drawing it then needs. */
	get simulates(): boolean {
		return this.plan.resources.some((r) => r.kind === "state");
	}

	setUniforms(values: Readonly<Record<string, UniformValue>>) {
		this.uniforms = values;
		for (const program of this.programs.values()) program.setUniforms(values);
	}

	/** Change the uniforms `changes` names, keeping the others. */
	updateUniforms(changes: Readonly<Record<string, UniformValue>>) {
		// A new object: frame programs see a change of uniforms by identity.
		this.uniforms = { ...this.uniforms, ...changes };
		for (const program of this.programs.values()) program.updateUniforms(changes);
	}

	/**
	 * Take what a newer plan of the same code changes: its uniforms, its loops'
	 * counts and sizes, and the frame values its programs read.
	 */
	update(plan: PlanOf<F>) {
		this.programs = programsById(plan, [...this.programs.values()]);
		for (const decl of planPasses(plan.passes)) {
			this.programs.get(decl.id)?.setFrameValues(decl.program.frameValues);
		}
		this.plan = plan;
		this.resources = new Map(plan.resources.map((r) => [r.id, r]));
		this.mediaSources = mediaSourcesOf(plan.resources);
		this.frameProgram = plan.frame;
		this.dependencies = new DependencyCache(this.frameValues, plan.frame);
		this.setUniforms(plan.uniforms);
	}

	/**
	 * The project time a media resource shows at `frame`: the frame's, unless
	 * a video's `time` says another. `values` runs the frame program, only
	 * when one is needed.
	 */
	private mediaTime(id: string, frame: FrameInputs, values: () => FrameValues): number {
		const resource = this.resources.get(id);
		const time = resource?.kind === "media" ? resource.time : undefined;
		if (time === undefined) return frame.time;
		return typeof time === "number" ? time : values().arg(time);
	}

	/** Decode the media the plan reads at `frame` (see `MediaLibrary.prepare`). */
	prepare(frame: FrameInputs, canvas: Size): Promise<TextureOf> {
		const sources = this.mediaSources;
		let values: FrameValues | undefined;
		const evaluated = () =>
			(values ??= this.frameValues.evaluate(this.frameProgram, {
				time: frame.time,
				delta: frame.delta,
				frame: frame.frame,
				canvas,
				passSize: canvas,
				uniforms: this.uniforms,
			} satisfies FrameEnv));
		return this.media.prepare(sources, (source) => this.mediaTime(source.id, frame, evaluated));
	}

	/** A pass's own texture, of `size` and `format`, with all its mip levels if `mips`. */
	private transient(
		id: string,
		{ width, height }: Size,
		format: TextureFormat,
		mips: boolean,
	): Texture {
		const levels = mips ? mipLevelCount({ width, height }) : 1;
		const existing = this.transients.get(id);
		if (
			existing?.width === width &&
			existing.height === height &&
			existing.format === format &&
			existing.mipLevelCount === levels
		) {
			return existing;
		}
		existing?.destroy();
		const texture = this.backend.createTexture({ width, height, format, levels });
		this.transients.set(id, texture);
		return texture;
	}

	/**
	 * Encode the passes drawing one frame into `target` (a linear texture), to
	 * be presented in `colorSpace`, the simulations stepping in `state`.
	 * Media is what's decoded so far of `frame`, unless `media` gives it.
	 */
	encode(
		encoder: Encoder,
		target: Texture,
		frame: FrameInputs,
		colorSpace: ColorSpace,
		state: SimulationState,
		{ media }: { media?: TextureOf } = {},
	) {
		const canvas: Size = { width: target.width, height: target.height };
		let timeValues: FrameValues | undefined;
		const timeOf = (id: string) =>
			this.mediaTime(id, frame, () => (timeValues ??= walk.evaluate(canvas)));
		const mediaOf: TextureOf =
			media ?? ((source) => this.media.texture(source, timeOf(source.id)));
		const walk = new PlanWalk<F>({
			plan: this.plan,
			resources: this.resources,
			frameProgram: this.frameProgram,
			frameValues: this.frameValues,
			uniforms: this.uniforms,
			dependencies: this.dependencies,
			frame,
			colorSpace,
			target,
			maxDimension: this.backend.maxTextureDimension,
			defaultFormat: LINEAR_FORMAT,
			programOf: (decl) => {
				const program = this.programs.get(decl.id);
				if (!program) throw new Error(`The pass "${decl.id}" isn't compiled.`);
				return program;
			},
			mediaOf,
			mediaSize: (id) => {
				const resource = this.resources.get(id);
				if (resource?.kind !== "media") return undefined;
				const texture = mediaOf({
					kind: "media",
					id,
					asset: resource.asset,
					...(resource.video ? { video: resource.video } : {}),
				});
				return { width: texture.width, height: texture.height };
			},
			emptyTexture: this.media.emptyTexture,
			state,
			persistent: (id, size, format, mips) => this.transient(id, size, format, mips),
			pool: this.pool,
		});
		for (const program of this.programs.values()) program.begin();
		const drawn = walk.run();
		for (const program of this.programs.values()) program.flush();
		drawn.forEach(({ draw, mips }, i) => {
			encoder.draw(draw, i === 0, i === drawn.length - 1);
			for (const texture of mips) encoder.generateMips(texture);
		});
	}

	destroy() {
		for (const program of this.programs.values()) program.destroy();
		for (const texture of this.transients.values()) texture.destroy();
		this.transients.clear();
		this.pool.destroy();
	}
}

/** The compiled programs of a plan's passes, by pass id, given in the order the passes run. */
function programsById(
	plan: Pick<RenderPlan, "passes">,
	programs: readonly CompiledProgram[],
): Map<string, CompiledProgram> {
	const found = new Map<string, CompiledProgram>();
	planPasses(plan.passes).forEach((decl, i) => {
		const program = programs[i];
		if (program) found.set(decl.id, program);
	});
	return found;
}

/**
 * Draws `ShaderProgram`s on a backend. A program draws a linear colour into
 * a float texture; presenting it encodes it for a canvas or an export, in the
 * colour space asked for.
 */
export class Renderer<F = FrameProgram> {
	/** The images and videos programs read. */
	readonly media: MediaLibrary;
	private pipelines = new Map<string, Promise<Shader>>();
	private linearTextures = new Map<string, Texture>();

	/**
	 * Told what the GPU refused that nothing else was watching for, e.g. being
	 * out of memory, and media that can't be used.
	 */
	onError: (message: string) => void = () => undefined;

	/**
	 * Frames to let the GPU work on before waiting for the oldest to finish,
	 * once measured; one until then. More let a program too heavy for the
	 * display lag the page further, so it's only more than one where waiting
	 * on one stalls.
	 */
	readonly framesInFlight: Promise<number>;
	/** Milliseconds between submitting work and being told it's done, at the least. */
	private completionLatency: Promise<number>;

	constructor(
		readonly backend: Backend,
		private frameValues: FrameValuesSource<F>,
	) {
		backend.onError = (message) => {
			this.onError(message);
		};
		this.media = new MediaLibrary(backend);
		this.media.onError = (message) => {
			this.onError(message);
		};
		this.completionLatency = completionLatency(backend).catch(() => 0);
		this.framesInFlight = this.completionLatency.then((latency) =>
			latency > SLOW_COMPLETION_MS ? SLOW_COMPLETION_FRAMES_IN_FLIGHT : 1,
		);
	}

	/** Times the programs' passes, when the backend can. */
	get timer() {
		return this.backend.timer;
	}

	/** Resolves when the device is lost (e.g. a driver reset); create a new renderer then. */
	get lost(): Promise<DeviceLost> {
		return this.backend.lost;
	}

	/** Compile a plan's programs; throws a `ProgramError` when one doesn't compile. */
	async compile(plan: PlanOf<F>): Promise<CompiledPlan<F>> {
		const resources = new Map(plan.resources.map((r) => [r.id, r]));
		const formatOf = (id: string): TextureFormat => {
			const resource = resources.get(id);
			return resource?.kind === "state" ||
				resource?.kind === "transient" ||
				resource?.kind === "loop"
				? resource.format
				: LINEAR_FORMAT;
		};
		const programs = await Promise.all(
			planPasses(plan.passes).map((decl) =>
				this.compileProgram(decl.program, decl.writes.map(formatOf)),
			),
		);
		return new CompiledPlan(this.backend, plan, programs, this.media, this.frameValues);
	}

	/** Compile `program`, drawing into textures of `formats`. */
	private async compileProgram(
		program: ShaderProgram,
		formats: readonly TextureFormat[],
	): Promise<CompiledProgram> {
		// The same code may read textures of other formats, bound as other sample types.
		const sampled = program.textures.map((t) => t.sampleType);
		const key = `${program.vertexEntry}|${program.fragmentEntry}|${formats.join(",")}|${sampled.join(",")}|${program.code}`;
		let shader = this.pipelines.get(key);
		if (shader) {
			// Most recently used last, so eviction drops the least recently used.
			this.pipelines.delete(key);
			this.pipelines.set(key, shader);
		} else {
			shader = this.backend.compile(program, formats);
			this.pipelines.set(key, shader);
			// A failed compile isn't worth keeping.
			shader.catch(() => this.pipelines.delete(key));
			for (const old of this.pipelines.keys()) {
				if (this.pipelines.size <= PIPELINE_CACHE_SIZE) break;
				this.pipelines.delete(old);
			}
		}
		return new CompiledProgram(program, this.backend.instantiate(await shader));
	}

	/** A linear texture of `size` for `slot`, reused while its size stays the same. */
	linearTexture(slot: string, { width, height }: Size): Texture {
		const existing = this.linearTextures.get(slot);
		if (existing?.width === width && existing.height === height) return existing;
		existing?.destroy();
		const texture = this.backend.createTexture({
			width,
			height,
			format: LINEAR_FORMAT,
			levels: 1,
		});
		this.linearTextures.set(slot, texture);
		return texture;
	}

	releaseLinearTexture(slot: string) {
		this.linearTextures.get(slot)?.destroy();
		this.linearTextures.delete(slot);
	}

	/**
	 * Draw `frames` at `size` without reading them back, only to step the
	 * plan's simulations in `state`: for the frames before an export's first.
	 */
	async simulate(
		plan: CompiledPlan<F>,
		frames: Iterable<FrameInputs>,
		size: Size,
		state: SimulationState,
		signal?: AbortSignal,
	) {
		const linear = this.linearTexture("simulate", size);
		const latency = await this.completionLatency;
		const target = Math.max(MIN_SIMULATE_BATCH_MS, SIMULATE_BATCH_LATENCIES * latency);
		// Batches start at a frame and double while they take less than the
		// target, halving past twice that, so the queue stays as short as it can.
		let batch = 1;
		let queued = 0;
		let start = performance.now();
		for (const frame of frames) {
			signal?.throwIfAborted();
			const media = await plan.prepare(frame, size);
			const encoder = this.backend.createEncoder();
			plan.encode(encoder, linear, frame, "srgb", state, { media });
			this.backend.submit(encoder);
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

	/**
	 * Draw one frame at `size` and read its pixels back: straight-alpha RGBA,
	 * 8 bits per channel, encoded in `colorSpace`, the simulations stepping
	 * in `state`.
	 */
	async readPixels(
		plan: CompiledPlan<F>,
		frame: FrameInputs,
		size: Size,
		colorSpace: ColorSpace,
		state: SimulationState,
	): Promise<Uint8ClampedArray<ArrayBuffer>> {
		const linear = this.linearTexture("readback", size);
		const output = this.backend.createTexture({
			width: size.width,
			height: size.height,
			format: READBACK_FORMAT,
			levels: 1,
			copySource: true,
		});
		try {
			const media = await plan.prepare(frame, size);
			const encoder = this.backend.createEncoder();
			plan.encode(encoder, linear, frame, colorSpace, state, { media });
			encoder.present(linear, output, { colorSpace, premultiply: false });
			this.backend.submit(encoder);
			return await this.backend.readPixels(output);
		} finally {
			output.destroy();
		}
	}

	destroy() {
		for (const texture of this.linearTextures.values()) texture.destroy();
		this.linearTextures.clear();
		this.media.destroy();
		this.backend.destroy();
	}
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
