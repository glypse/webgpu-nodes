import type { ColorSpace, FrameRef, PropsSchema, RenderPlan } from "$core";

import type { Timing } from "./core";

export type RendererKind = "webgpu" | "webgl2";

/** The inputs an emitted frame program reads, as `frameProgramTypeScript` declares them. */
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
 * A frame program emitted as TypeScript. `frameValues` returns one array of
 * components per entry of `frameRefs`, in order, and `frameDependencies` gives
 * each entry's loops and textures.
 */
export type EmittedFrame = {
	readonly frameRefs: readonly FrameRef[];
	readonly frameDependencies: readonly EmittedDependencies[];
	frameValues(inputs: EmittedFrameInputs): readonly (readonly number[])[];
};

/** A render plan an export draws: the core's plan with its frame program emitted. */
export type ExportedPlan = Omit<RenderPlan, "frame" | "player"> & { frame: EmittedFrame };

/**
 * Everything a player needs to draw a project without the core. Generated as
 * `project.ts`; the types are the core's, imported as types only.
 */
export type ExportedProject = {
	/** The passes (WGSL, and GLSL when `renderers` has WebGL 2), uniforms and resources. */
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
