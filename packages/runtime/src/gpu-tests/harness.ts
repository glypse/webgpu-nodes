import {
	type Asset,
	type ColorSpace,
	type GraphDocumentNode,
	GraphModel,
	type GraphProject,
	libraryGroupDocument,
	type NodeData,
	type NodeType,
	PLAN_TARGET,
	type RenderPlan,
	ROOT_ID,
	type ShaderOptions,
	standardLibrary,
	type StandardLibraryEntry,
} from "$core";
import {
	type Backend,
	type CompiledPlan,
	type FrameInputs,
	Renderer,
	type Size,
	WebGl2Backend,
	WebGpuBackend,
} from "$player";

import { compileRenderPlan } from "../wasm-player";

/** The graphics API a device draws with. */
export type BackendKind = "webgpu" | "webgl2";

export type TestNode = { id: string; type: NodeType; data?: NodeData; group?: string };

/** `[source, sourceHandle, target, targetHandle]` */
export type TestLink = [string, string, string, string];

const ORIGIN = { x: 0, y: 0 };

/**
 * A graph of one document, its Output node being `out`. `definitions` are the
 * project's own groups, keyed by the id a node's `group` names; any other `group`
 * is a standard-library group.
 */
export function graph(
	nodes: TestNode[],
	links: TestLink[],
	assets: Asset[] = [],
	definitions: Record<string, GraphProject["definitions"][string]> = {},
): GraphModel {
	const project: GraphProject = {
		definitions: {
			...definitions,
			[ROOT_ID]: {
				nodes: [
					{ id: "out", type: "frag-output", data: {}, position: ORIGIN },
					...nodes.map(({ id, type, data = {}, group }): GraphDocumentNode => ({
						id,
						type,
						data,
						position: ORIGIN,
						...(group === undefined
							? {}
							: {
									group: definitions[group]
										? { definitionRef: group, locked: false }
										: { definitionRef: entry(group).ref, locked: true },
								}),
					})),
				],
				edges: links.map(([source, sourceHandle, target, targetHandle], i) => ({
					id: String(i),
					source,
					sourceHandle,
					target,
					targetHandle,
				})),
			},
		},
		assets,
	};
	return new GraphModel(project);
}

/** The latest version of a standard-library group. */
export function entry(id: string): StandardLibraryEntry {
	const found = standardLibrary.find((e) => e.id === id);
	if (!found) throw new Error(`no standard-library group "${id}"`);
	return found;
}

/** The id of a group's input or output, by its label. */
export function socket(group: string, side: "inputs" | "outputs", label: string): string {
	const found = libraryGroupDocument(group)[side].find((h) => h.label === label);
	if (!found) throw new Error(`"${group}" has no ${side} labelled "${label}"`);
	return found.id;
}

/** A frame drawn to be read: linear RGBA as the program gave it, rows down. */
export class Pixels {
	constructor(
		readonly size: Size,
		readonly data: Float32Array,
	) {}

	at(x: number, y: number): [number, number, number, number] {
		const i = (y * this.size.width + x) * 4;
		const component = (k: number) => this.data[i + k] ?? NaN;
		return [component(0), component(1), component(2), component(3)];
	}
}

/** What a draw can read back: `rgba32float` keeps what half floats round. */
export type TargetFormat = "rgba16float" | "rgba32float";

const FIRST_FRAME: FrameInputs = { time: 0, delta: 1 / 60, frame: 0 };

export type DrawOptions = {
	colorSpace?: ColorSpace;
	/** Frames drawn in sequence share one; the caller destroys it. See `TestGpu.simulation`. */
	state?: CompiledPlan;
};

/**
 * A device to draw test graphs with, failing on anything the backend refuses.
 * Plans are generated for the backend: WebGL 2 needs each pass's GLSL.
 */
export class TestGpu {
	private cameraPicture: ImageBitmap | undefined;
	private files = new Map<string, Blob>();
	private errors: string[] = [];

	private constructor(
		readonly renderer: Renderer,
		private gpu: Backend,
		readonly kind: BackendKind,
	) {
		renderer.onError = (message) => this.errors.push(message);
		renderer.media.setFiles((id) => this.files.get(id));
	}

	/** Throws when the backend isn't available here. */
	static async create(kind: BackendKind): Promise<TestGpu> {
		const backend = kind === "webgpu" ? await WebGpuBackend.create() : WebGl2Backend.create();
		return new TestGpu(new Renderer(backend), backend, kind);
	}

	/** The options to generate a render plan with for this backend. */
	get shader(): ShaderOptions {
		return { glsl: this.kind === "webgl2" };
	}

	addFile(asset: string, file: Blob) {
		this.files.set(asset, file);
	}

	/**
	 * Has every camera show `picture`, or none with `undefined`, as the stand-in for the page's
	 * cameras: the same picture for each device.
	 */
	async setCameraPicture(picture: Blob | undefined) {
		this.cameraPicture?.close();
		this.cameraPicture = undefined;
		const { media } = this.renderer;
		if (!picture) {
			media.cameras = undefined;
			return;
		}
		const bitmap = await createImageBitmap(picture, { premultiplyAlpha: "none" });
		this.cameraPicture = bitmap;
		media.cameras = {
			picture: () => ({
				version: 1,
				width: bitmap.width,
				height: bitmap.height,
				source: bitmap,
			}),
		};
	}

	/** Throws what WebGPU refused since the last call, if anything. */
	check() {
		const [first] = this.errors.splice(0);
		if (first !== undefined) throw new Error(first);
	}

	/**
	 * The renderer builds the last pass's pipeline for half floats unless the
	 * plan has a resource for its target, which is how another `format` is asked for.
	 */
	async compile(plan: RenderPlan, format: TargetFormat = "rgba16float"): Promise<CompiledPlan> {
		if (format === "rgba16float") return compileRenderPlan(this.renderer, plan);
		const compiled = await compileRenderPlan(this.renderer, {
			...plan,
			resources: [
				...plan.resources,
				{
					id: PLAN_TARGET,
					kind: "transient",
					size: { kind: "scale", scale: 1, of: "canvas" },
					format,
				},
			],
		});
		compiled.setTargetFormat(format);
		return compiled;
	}

	/** `format` is the one of the target; it is the one the plan is compiled for. */
	async draw(
		plan: RenderPlan,
		size: Size,
		frame = FIRST_FRAME,
		format: TargetFormat = "rgba16float",
		options: DrawOptions = {},
	): Promise<Pixels> {
		const compiled = await this.compile(plan, format);
		try {
			return await this.drawCompiled(compiled, size, frame, options);
		} finally {
			compiled.destroy();
		}
	}

	/**
	 * `format` must be the one `compiled` was compiled for. Frames drawn in
	 * sequence share one `options.state` (see `simulation`), as a run of the
	 * project does; without one, the frame starts from no state.
	 */
	async drawCompiled(
		compiled: CompiledPlan,
		size: Size,
		frame = FIRST_FRAME,
		{ colorSpace = "srgb", state: given }: DrawOptions = {},
	): Promise<Pixels> {
		const plan = given ?? compiled.fork();
		let data: Float32Array;
		try {
			data = await this.gpu.checked(async () => {
				await plan.draw(frame, {
					size,
					colour: colorSpace,
					presentation: { to: "none" },
					exact: true,
				});
				return this.gpu.readFloats(plan.target());
			});
		} finally {
			if (!given) plan.destroy();
		}
		this.check();
		return new Pixels(size, data);
	}

	/** A state for `drawCompiled` to carry from frame to frame: a fork of `compiled`. Destroy it when done. */
	simulation(compiled: CompiledPlan): CompiledPlan {
		return compiled.fork();
	}

	/**
	 * Milliseconds a frame of `plan` takes with the GPU kept busy, and the CPU part
	 * of it spent encoding and submitting, from the fastest of a few runs. On WebGL 2
	 * `submit` issues the recorded GL calls, so that part is included in `encoding`.
	 * `gpu` is the median time the GPU spent on a frame's passes, where the device can time them.
	 */
	async frameTime(
		plan: RenderPlan,
		size: Size,
		frames = 40,
	): Promise<{ frame: number; encoding: number; gpu?: number }> {
		const { backend } = this.renderer;
		const compiled = await this.compile(plan);
		const state = compiled.fork();
		// The time is all that changes between frames, so most passes would be left out.
		state.setDrawAll(true);
		const run = async () => {
			let encoding = 0;
			const start = performance.now();
			for (let i = 0; i < frames; i++) {
				const frame = { time: i / 60, delta: 1 / 60, frame: i };
				const encodeStart = performance.now();
				await state.draw(frame, { size, colour: "srgb", presentation: { to: "none" } });
				encoding += performance.now() - encodeStart;
				// A short queue keeps the GPU clocked up without piling frames up.
				if (i % 3 === 2) await backend.done();
			}
			await backend.done();
			return { frame: (performance.now() - start) / frames, encoding: encoding / frames };
		};
		try {
			await run();
			const runs = [await run(), await run(), await run()];
			const best = runs.reduce((best, r) => (r.frame < best.frame ? r : best));
			const gpu = await this.gpuTime(state, size);
			return gpu === undefined ? best : { ...best, gpu };
		} finally {
			state.destroy();
			compiled.destroy();
		}
	}

	/** The median milliseconds the GPU spends on a frame's passes over 30 frames, or nothing without timestamp queries. */
	private async gpuTime(state: CompiledPlan, size: Size): Promise<number | undefined> {
		const { timer } = this.renderer.backend;
		if (!timer) return undefined;
		const samples: number[] = [];
		for (let i = 0; i < 40; i++) {
			const timing = timer.begin();
			await state.draw(
				{ time: i / 60, delta: 1 / 60, frame: i },
				{ size, colour: "srgb", presentation: { to: "none" }, timing },
			);
			const seconds = await timing?.end();
			// The first frames warm the clock up.
			if (seconds !== undefined && i >= 10) samples.push(seconds * 1000);
		}
		samples.sort((a, b) => a - b);
		return samples[Math.floor(samples.length / 2)];
	}

	destroy() {
		this.renderer.destroy();
	}
}
