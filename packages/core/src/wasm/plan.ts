// The render plan and frame program as the WASM core writes them, for the
// runtime to read. Shapes only: the core computes them.

import type { VideoPlayback } from "../generated/VideoPlayback";

export type { VideoPlayback };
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

/** A program's GLSL ES 3.00 for WebGL2: both stages, and the names the runtime binds them by. */
export type GlslProgram = {
	vertexSource: string;
	fragmentSource: string;
	/** The GLSL interface block of each uniform block, by its WGSL binding. */
	blocks: { binding: number; name: string }[];
	/** A combined sampler of the fragment: its uniform, and the WGSL bindings of its texture and sampler. */
	samplers: { name: string; texture: number; sampler: number | null }[];
};

/** Why a program has no GLSL: the translation's error, for this program alone. */
export type GlslFailure = { error: string };

/** A program's textures and samplers, which render and compute programs bind alike. */
type ProgramBindings = {
	frame: UniformBlock;
	uniforms: UniformBlock;
	frameValues: FrameValuesBlock;
	textures: {
		binding: number;
		source: TextureSource;
		sampleType: TextureSampleType;
		/** The frame field holding the texture's mip level count, when the shader reads it. */
		levels?: string;
	}[];
	samplers: { binding: number; filter: SamplerFilter; address: SamplerAddress }[];
	/** The storage buffers it binds, absent when it has none. */
	buffers?: ProgramBuffer[];
};

/** A buffer a program binds: the resource, its element, and whether the program writes it. */
export type ProgramBuffer = { binding: number; id: string; element: WgslType; write: boolean };

export type ShaderProgram = ProgramBindings & {
	code: string;
	vertexEntry: string;
	fragmentEntry: string;
	targets?: readonly WgslType[];
	/** Present when the plan was asked for GLSL. */
	glsl?: GlslProgram | GlslFailure;
};

/** A compute pass's program: its entry point, and the storage textures it writes, by binding. */
export type ComputeProgram = ProgramBindings & {
	code: string;
	entry: string;
	workgroupSize: [number, number];
	storage: { binding: number; format: TextureFormat; scattered?: boolean }[];
	workgroupMemory: number;
	/** What the dispatch covers, a written resource's size or a size of its own, and the texels each workgroup covers. */
	domain: ({ resource: string } | { size: TextureSize }) & {
		texelsPerWorkgroup: [number, number];
	};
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
	| { id: string; kind: "empty" }
	| { id: string; kind: "buffer"; element: WgslType; length: FrameArg }
	| {
			id: string;
			kind: "state-buffer";
			buffer: string;
			read: StateRead;
			element: WgslType;
			length: FrameArg;
			simulation: string;
	  }
	| {
			id: string;
			kind: "loop-buffer";
			buffer: string;
			read: LoopRead;
			element: WgslType;
			loop: string;
	  };

type PassBase = {
	id: string;
	reads: string[];
	writes: string[];
	simulation?: { id: string; stage?: SimulationStage };
};

export type PassDecl =
	| (PassBase & { kind: "render"; program: ShaderProgram })
	| (PassBase & { kind: "compute"; program: ComputeProgram });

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
	/** Absent when the loop keeps no buffer. */
	buffers?: { id: string; buffer: string; element: WgslType; length: FrameArg }[];
	start: PlanNode[];
	body: PlanNode[];
	next: PlanNode[];
};

/** A copy between buffers, as far as both reach, the rest of the target 0. */
export type CopyDecl = {
	id: string;
	kind: "copy";
	/** A buffer, `null` for all 0. */
	source: string | null;
	target: string;
	/** Where `skip` isn't 0, `buffer` is copied instead. */
	keep?: { buffer: string; skip: FrameArg };
	simulation?: { id: string; stage?: SimulationStage };
};

export type PlanNode = PassDecl | LoopDecl | CopyDecl;

export type FrameSource =
	| "time"
	| "delta"
	| "frame"
	| "canvas"
	| "pass-size"
	| `iteration:${string}`
	| `texture-size:${string}`
	| `buffer-length:${string}`
	| `live:${string}`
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

/** A step of a frame program's JSON form, which `frameProgramOf` reads. */
export type FrameStep =
	| NodeStep
	| RepeatStep
	| (StepBase & { kind: "read"; input: FrameInput; type?: WgslType })
	| (StepBase & { kind: "texel"; size: FrameInput; level?: FrameInput });

/** What a frame program's sources are while a pass is drawn. */
export type FrameEnv = {
	time: number;
	delta: number;
	frame: number;
	canvas: Size;
	passSize: Size;
	iteration?: (loop: string) => number | undefined;
	textureSize?: (resource: string) => (Size & { levels?: number }) | undefined;
	/** The value of a Block to Frame node at this frame, by node id. */
	blocks?: (node: string) => number | undefined;
	/** The live values at this frame, by name: one the host hasn't given reads as its default. */
	live?: (name: string) => number | undefined;
	uniforms?: Readonly<Record<string, number | readonly number[]>>;
};

export type FrameDependencies = {
	loops: Set<string>;
	textures: Set<string>;
	blocks: Set<string>;
	live: Set<string>;
};

export const DISPLAY_P3_FIELD = "display_p3";
export const SIMULATION_DELTA_FIELD = "simulation_delta";

/** What the last pass of a plan writes: the frame drawn. */
export const PLAN_TARGET = "target";

/** The playback of a video that plays from its start at the project's speed. */
export const DEFAULT_PLAYBACK: VideoPlayback = { start: 0, speed: 1, end: "loop" };

/** The output of a Video node giving the frame interval, in seconds. */
export const VIDEO_INTERVAL = "interval";
