// The render plan and frame program as the WASM core writes them, for the
// runtime to read. Shapes only: the core computes them.

import type { VideoPlayback } from "../generated/VideoPlayback";

export type { VideoPlayback };
import type { InputValue } from "../generated/InputValue";
import type { NodeData } from "../generated/NodeData";
import type { NodeInputDef, SamplerAddress, SamplerFilter, ZoneItem } from "../types/descriptors";
import type { SocketType, WgslType } from "../types/values";
import type { Value } from "./wire";

export type TextureFormat =
	| "rgba16float"
	| "rg16float"
	| "r16float"
	| "rgba32float"
	| "rg32float"
	| "r32float"
	| "rgba8unorm"
	| "rgba32uint"
	| "rg32uint"
	| "r32uint"
	| "rgba32sint"
	| "rg32sint"
	| "r32sint";

export type Size = { width: number; height: number };

export type TextureSampleType = "float" | "unfilterable-float" | "sint" | "uint";

/** A plan's frame value, a literal, or a value of the plan's frame program. */
export type FrameArg = number | { frame: FrameRef };

export type TextureSize =
	| { kind: "scale"; scale: FrameArg; of: "canvas" | { resource: string } }
	| { kind: "pixels"; width: FrameArg; height: FrameArg };

export const CANVAS_SIZE: TextureSize = { kind: "scale", scale: 1, of: "canvas" };

export type LoopRead = "current" | "next" | "final";
export type LoopStage = "start" | "next";
export type StateRead = "previous" | "current";
export type SimulationStage = "start" | "step";
export type SimulationRef = { path: readonly string[]; zone: string };
export type SocketRef = { path: readonly string[]; node: string; handle: string };

export type UniformValue =
	number | [number, number] | [number, number, number] | [number, number, number, number];

/** An unlinked input a uniform holds: what it's read as, and its value when the node stores none. */
export type UniformInput = {
	node: string;
	input: string;
	type: WgslType;
	fallback: InputValue | undefined;
};

export const EMPTY_TEXTURE = "empty";

/** An item of a Render Texture node as a pass draws it. */
export type RenderItemDraw = {
	id: string;
	item: string;
	type: WgslType;
	format: TextureFormat;
};

/** How an item of a Render Texture node is drawn: one pass draws a run of its items, as colour attachments. */
export type RenderDraw = {
	path: readonly string[];
	node: string;
	run: readonly RenderItemDraw[];
	like?: TextureSource;
};

/** An image a Texture socket reads. `id` names it: sockets reading the same image have the same id. */
export type TextureSource =
	| { kind: "media"; id: string; asset: string; video?: VideoPlayback; time?: FrameArg }
	| {
			kind: "render";
			id: string;
			target: SocketRef;
			size: TextureSize;
			format: TextureFormat;
			mips?: true;
			draw?: RenderDraw;
	  }
	| {
			kind: "state";
			id: string;
			texture: string;
			read: StateRead;
			format: TextureFormat;
			size: TextureSize;
			simulation: SimulationRef;
	  }
	| {
			kind: "loop";
			id: string;
			texture: string;
			read: LoopRead;
			format: TextureFormat;
			size: TextureSize;
			loop: SimulationRef;
	  }
	| { kind: "empty"; id: typeof EMPTY_TEXTURE };

/** A state item of a simulation, as computed at its instance. */
export type StateItem = {
	item: ZoneItem;
	type: SocketType;
	format: TextureFormat;
	size: TextureSize;
	like?: TextureSource;
	texture: string;
};

export type UniformScalar = "f32" | "u32" | "i32";

export type UniformField = {
	offset: number;
	scalar: UniformScalar;
	components: 1 | 2 | 3 | 4;
};

export type UniformBlock = {
	binding: number;
	size: number;
	fields: Readonly<Record<string, UniformField>>;
};

export type FrameValuesBlock = UniformBlock & {
	fields: Readonly<Record<string, UniformField & { ref: FrameRef }>>;
};

export type ShaderProgram = {
	code: string;
	vertexEntry: string;
	fragmentEntry: string;
	frame: UniformBlock;
	uniforms: UniformBlock;
	frameValues: FrameValuesBlock;
	textures: readonly {
		binding: number;
		source: TextureSource;
		sampleType: TextureSampleType;
	}[];
	samplers: readonly { binding: number; filter: SamplerFilter; address: SamplerAddress }[];
	targets?: readonly WgslType[];
};

export type ResourceDecl =
	| {
			id: string;
			kind: "transient";
			size: TextureSize;
			format: TextureFormat;
			mips?: true;
	  }
	| { id: string; kind: "media"; asset: string; video?: VideoPlayback; time?: FrameArg }
	| {
			id: string;
			kind: "state";
			texture: string;
			read: StateRead;
			format: TextureFormat;
			size: TextureSize;
			simulation: string;
	  }
	| {
			id: string;
			kind: "loop";
			texture: string;
			read: LoopRead;
			format: TextureFormat;
			size: TextureSize;
			loop: string;
	  }
	| { id: string; kind: "empty" };

export type PassDecl = {
	id: string;
	kind: "render";
	program: ShaderProgram;
	reads: string[];
	writes: string[];
	simulation?: { id: string; stage?: SimulationStage };
};

export type LoopItem = {
	id: string;
	texture: string;
	format: TextureFormat;
	size: TextureSize;
};

export type LoopDecl = {
	id: string;
	kind: "loop";
	iterations: FrameArg;
	max: number;
	items: LoopItem[];
	start: PlanNode[];
	body: PlanNode[];
	next: PlanNode[];
};

export type PlanNode = PassDecl | LoopDecl;

export type RenderPlan = {
	resources: ResourceDecl[];
	passes: PlanNode[];
	uniforms: Record<string, UniformValue>;
	uniformInputs: ReadonlyMap<string, UniformInput>;
	frame: FrameProgram;
};

export type FrameSource =
	| "time"
	| "delta"
	| "frame"
	| "canvas"
	| "pass-size"
	| `iteration:${string}`
	| `texture-size:${string}`
	| `uniform:${string}`;

export type FrameRef = { step: number; output: string; component?: number };

export type FrameInput =
	| { literal: Value; type: WgslType }
	| { ref: FrameRef; type: WgslType }
	| { source: FrameSource; type: WgslType }
	| { loop: string; item: string; type: WgslType };

type StepBase = { loop?: string };

export type NodeStep = StepBase & {
	kind: "node";
	type: string;
	data: NodeData;
	inputTypes: Record<string, WgslType>;
	outputTypes: Record<string, WgslType>;
	outputType: WgslType;
	resolvedInputs: NodeInputDef[];
	inputs: Record<string, FrameInput>;
	operands: Record<string, FrameInput[]>;
	present: string[];
};

export type RepeatStep = StepBase & {
	kind: "repeat";
	id: string;
	iterations: FrameInput;
	max: number;
	items: { id: string; type: WgslType; initial: FrameInput; next: FrameInput }[];
};

export type FrameStep =
	| NodeStep
	| RepeatStep
	| (StepBase & { kind: "read"; input: FrameInput; type?: WgslType })
	| (StepBase & { kind: "texel"; size: FrameInput; level?: FrameInput });

export type FrameProgram = { steps: FrameStep[] };

/** What a frame program's sources are while a pass is drawn. */
export type FrameEnv = {
	time: number;
	delta: number;
	frame: number;
	canvas: Size;
	passSize: Size;
	iteration?: (loop: string) => number | undefined;
	textureSize?: (resource: string) => (Size & { levels?: number }) | undefined;
	uniforms?: Readonly<Record<string, number | readonly number[]>>;
};

export type FrameDependencies = {
	loops: Set<string>;
	textures: Set<string>;
};

export const DISPLAY_P3_FIELD = "display_p3";
export const SIMULATION_DELTA_FIELD = "simulation_delta";

/** What the last pass of a plan writes: the frame drawn. */
export const PLAN_TARGET = "target";

/** The playback of a video that plays from its start at the project's speed. */
export const DEFAULT_PLAYBACK: VideoPlayback = { start: 0, speed: 1, end: "loop" };

/** The output of a Video node giving the frame interval, in seconds. */
export const VIDEO_INTERVAL = "interval";
