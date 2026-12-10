import {
	type Asset,
	type ColorSpace,
	type GraphDocumentNode,
	GraphModel,
	type GraphProject,
	type NodeData,
	type NodeType,
	PLAN_TARGET,
	type RenderPlan,
	ROOT_ID,
	type ShaderOptions,
	standardLibrary,
	type StandardLibraryEntry,
} from "$core";

import type { Backend, Texture } from "../backend";
import { type CompiledPlan, type FrameInputs, Renderer, type Size } from "../renderer";
import { SimulationState } from "../simulation";
import { WebGl2Backend } from "../webgl2/backend";
import { WebGpuBackend } from "../webgpu/backend";

/** The graphics API a device draws with. */
export type BackendKind = "webgpu" | "webgl2";

export type TestNode = { id: string; type: NodeType; data?: NodeData; group?: string };

/** `[source, sourceHandle, target, targetHandle]` */
export type TestLink = [string, string, string, string];

const ORIGIN = { x: 0, y: 0 };

/** A graph of one document, its Output node being `out`. */
export function graph(nodes: TestNode[], links: TestLink[], assets: Asset[] = []): GraphModel {
	const project: GraphProject = {
		definitions: {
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
							: { group: { definitionRef: entry(group).ref, locked: true } }),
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
	const found = entry(group).definition[side]?.find((h) => h.label === label);
	if (!found) throw new Error(`"${group}" has no ${side} labelled "${label}"`);
	return found.id;
}

/** A frame drawn to be read: linear RGBA as the program gave it, rows down. */
export class Pixels {
	constructor(
		readonly size: Size,
		private data: Float32Array,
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
	state?: SimulationState;
};

/**
 * A device to draw test graphs with, failing on anything the backend refuses.
 * Plans are generated for the backend: WebGL 2 needs each pass's GLSL.
 */
export class TestGpu {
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

	/** Throws what WebGPU refused since the last call, if anything. */
	check() {
		const [first] = this.errors.splice(0);
		if (first !== undefined) throw new Error(first);
	}

	/**
	 * The renderer builds the last pass's pipeline for half floats unless the
	 * plan has a resource for its target, which is how another `format` is asked for.
	 */
	compile(plan: RenderPlan, format: TargetFormat = "rgba16float"): Promise<CompiledPlan> {
		if (format === "rgba16float") return this.renderer.compile(plan);
		return this.renderer.compile({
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
			return await this.drawCompiled(compiled, size, frame, format, options);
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
		format: TargetFormat = "rgba16float",
		{ colorSpace = "srgb", state: given }: DrawOptions = {},
	): Promise<Pixels> {
		const target = this.target(size, format);
		const state = given ?? new SimulationState(this.renderer.backend);
		let data: Float32Array;
		try {
			data = await this.gpu.checked(async () => {
				const media = await compiled.prepare(frame, size);
				const encoder = this.gpu.createEncoder();
				compiled.encode(encoder, target, frame, colorSpace, state, { media });
				this.gpu.submit(encoder);
				return this.gpu.readFloats(target);
			});
		} finally {
			target.destroy();
			if (!given) state.destroy();
		}
		this.check();
		return new Pixels(size, data);
	}

	/** A state for `drawCompiled` to carry from frame to frame; destroy it when done. */
	simulation(): SimulationState {
		return new SimulationState(this.renderer.backend);
	}

	/**
	 * Milliseconds a frame of `plan` takes with the GPU kept busy, and the CPU part
	 * of it spent encoding and submitting, from the fastest of a few runs. On WebGL 2
	 * `submit` issues the recorded GL calls, so that part is included in `encoding`.
	 */
	async frameTime(
		plan: RenderPlan,
		size: Size,
		frames = 40,
	): Promise<{ frame: number; encoding: number }> {
		const { backend } = this.renderer;
		const compiled = await this.compile(plan);
		const target = this.target(size);
		const state = new SimulationState(backend);
		const media = await compiled.prepare(FIRST_FRAME, size);
		const run = async () => {
			let encoding = 0;
			const start = performance.now();
			for (let i = 0; i < frames; i++) {
				const encoder = backend.createEncoder();
				const frame = { time: i / 60, delta: 1 / 60, frame: i };
				const encodeStart = performance.now();
				compiled.encode(encoder, target, frame, "srgb", state, { media });
				backend.submit(encoder);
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
			return runs.reduce((best, r) => (r.frame < best.frame ? r : best));
		} finally {
			compiled.destroy();
			target.destroy();
			state.destroy();
		}
	}

	destroy() {
		this.renderer.destroy();
	}

	/** A texture of `size` the frames are drawn into, read back as `format`. */
	private target(size: Size, format: TargetFormat = "rgba16float"): Texture {
		return this.gpu.createTexture({ ...size, format, levels: 1, copySource: true });
	}
}
