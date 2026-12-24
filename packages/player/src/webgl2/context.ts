import type { Framebuffers } from "./framebuffers";
import type { SamplerCache } from "./sampler";

/** `value`, or a throw: WebGL returns null for an object it can't make, which happens once the context is lost. */
export function created<T>(value: T | null, what: string): T {
	if (value === null) throw new Error(`Couldn't create ${what}.`);
	return value;
}

/** What the backend's objects share: the context, its limits, and the state they bind into. */
export type GlContext = {
	readonly gl: WebGL2RenderingContext;
	/** The canvas `gl` draws into, which surfaces copy from. */
	readonly canvas: HTMLCanvasElement;
	/** Bound for every draw: the shaders take their vertices from the vertex index. */
	readonly vertexArray: WebGLVertexArrayObject;
	readonly samplers: SamplerCache;
	readonly framebuffers: Framebuffers;
	/** Whether KHR_parallel_shader_compile is enabled: its completion status can be polled. */
	readonly parallelCompile: boolean;
	readonly limits: {
		drawBuffers: number;
		textureUnits: number;
		uniformBindings: number;
		uniformAlignment: number;
	};
};

const MAX_ERRORS = 16;

/** The errors the context has raised since the last call, by name. */
export function takeGlErrors(gl: WebGL2RenderingContext): string[] {
	const names = new Map<number, string>([
		[gl.INVALID_ENUM, "INVALID_ENUM"],
		[gl.INVALID_VALUE, "INVALID_VALUE"],
		[gl.INVALID_OPERATION, "INVALID_OPERATION"],
		[gl.INVALID_FRAMEBUFFER_OPERATION, "INVALID_FRAMEBUFFER_OPERATION"],
		[gl.OUT_OF_MEMORY, "OUT_OF_MEMORY"],
		[gl.CONTEXT_LOST_WEBGL, "CONTEXT_LOST_WEBGL"],
	]);
	const found: string[] = [];
	// A lost context reports its error on every call, so the loop is bounded.
	for (let i = 0; i < MAX_ERRORS; i++) {
		const error = gl.getError();
		if (error === gl.NO_ERROR) break;
		found.push(names.get(error) ?? `0x${error.toString(16)}`);
	}
	return found;
}
