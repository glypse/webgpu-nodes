import type { ColorSpace, FrameEnv, FrameRef, FrameValues, PropsSchema } from "$core";

import type { Timing } from "./clock";
import type { FrameValuesSource } from "./frame-values";
import type { PlanOf } from "./renderer";

export type RendererKind = "webgpu" | "webgl2";

/** The inputs an emitted `frameValues` reads, as `frameProgramTypeScript` declares them. */
export type EmittedFrameInputs = {
	time: number;
	delta: number;
	frame: number;
	canvas: readonly [number, number];
	passSize: readonly [number, number];
	/** By loop id: the iteration being run, or undefined outside it. */
	iterations: Readonly<Record<string, number | undefined>>;
	/** By texture id: width, height and mip levels, NaN width when the size is unknown. */
	textureSizes: Readonly<Record<string, readonly [number, number, number]>>;
	/** By uniform name: its components, or undefined when the plan has no such uniform. */
	uniforms: Readonly<Record<string, readonly number[] | undefined>>;
};

/** The loops and textures a reference's value reads, by id. */
export type EmittedDependencies = {
	readonly loops: readonly string[];
	readonly textures: readonly string[];
};

/**
 * A frame program emitted as TypeScript: the export's stand-in for the core's
 * `FrameProgram` handle. `frameValues` returns one array of components per
 * entry of `frameRefs`, in order, and `frameDependencies` gives each entry's
 * loops and textures.
 */
export type EmittedFrame = {
	readonly frameRefs: readonly FrameRef[];
	readonly frameDependencies: readonly EmittedDependencies[];
	frameValues(inputs: EmittedFrameInputs): readonly (readonly number[])[];
};

/** A render plan an export draws: the core's plan with its frame program emitted. */
export type ExportedPlan = PlanOf<EmittedFrame>;

/**
 * Everything a player needs to draw a project without the core. Generated as
 * `project.ts`; the types are the core's, imported as types only.
 */
export type ExportedProject = {
	/** The passes (WGSL, and GLSL when `renderers` has WebGL 2), uniforms, resources and frame program. */
	plan: ExportedPlan;
	/** The root's exposed inputs, each with the binding a player writes it through. */
	props: PropsSchema;
	/** The renderers the export was generated with, in no particular order. */
	renderers: readonly RendererKind[];
	/** The URL of each asset the plan reads, by asset id. */
	assets: Readonly<Record<string, string>>;
	timing: Timing;
	colorSpace: ColorSpace;
};

/** The emitted inputs `env` stands for. Textures and loops are read through proxies, so only what the program reads is asked for. */
export function emittedInputs(env: FrameEnv): EmittedFrameInputs {
	return {
		time: env.time,
		delta: env.delta,
		frame: env.frame,
		canvas: [env.canvas.width, env.canvas.height],
		passSize: [env.passSize.width, env.passSize.height],
		iterations: new Proxy<Record<string, number | undefined>>(
			{},
			{ get: (_, id) => (typeof id === "string" ? env.iteration?.(id) : undefined) },
		),
		textureSizes: new Proxy<Record<string, readonly [number, number, number]>>(
			{},
			{
				get: (_, id) => {
					const size = typeof id === "string" ? env.textureSize?.(id) : undefined;
					// The same unknown size the core's evaluator reads: a NaN width.
					return size ? [size.width, size.height, size.levels ?? 0] : [Number.NaN, 0, 0];
				},
			},
		),
		uniforms: new Proxy<Record<string, readonly number[] | undefined>>(
			{},
			{
				get: (_, name) => {
					const value = typeof name === "string" ? env.uniforms?.[name] : undefined;
					return typeof value === "number" ? [value] : value;
				},
			},
		),
	};
}

function refKey({ step, output, component }: FrameRef): string {
	return `${String(step)}:${output}:${component === undefined ? "" : String(component)}`;
}

const indexes = new WeakMap<EmittedFrame, Map<string, number>>();

function indexOf(frame: EmittedFrame, ref: FrameRef): number {
	let index = indexes.get(frame);
	if (!index) {
		index = new Map(frame.frameRefs.map((r, i) => [refKey(r), i]));
		indexes.set(frame, index);
	}
	const found = index.get(refKey(ref));
	if (found === undefined) {
		throw new Error(
			`The frame program has no value for ${refKey(ref)}: the export's frameRefs must name every reference the plan reads.`,
		);
	}
	return found;
}

/**
 * Runs an emitted frame program as the player's `FrameValuesSource`. The
 * module runs once per evaluation, when a value is first read.
 */
export const emittedFrameValues: FrameValuesSource<EmittedFrame> = {
	evaluate(frame, env): FrameValues {
		let outputs: readonly (readonly number[])[] | undefined;
		const valuesOf = () => (outputs ??= frame.frameValues(emittedInputs(env)));
		const component = (ref: FrameRef, i: number): number =>
			valuesOf()[indexOf(frame, ref)]?.[i] ?? 0;
		return {
			arg: (arg) => (typeof arg === "number" ? arg : component(arg.frame, 0)),
			component,
			prepare: () => undefined,
		};
	},
	dependencies(frame, refs) {
		const loops = new Set<string>();
		const textures = new Set<string>();
		for (const ref of refs) {
			const found = frame.frameDependencies[indexOf(frame, ref)];
			for (const id of found?.loops ?? []) loops.add(id);
			for (const id of found?.textures ?? []) textures.add(id);
		}
		return { loops, textures };
	},
};
