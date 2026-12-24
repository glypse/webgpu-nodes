import { ProgramError } from "../backend";
import { created } from "./context";
import { glslDiagnostics } from "./diagnostics";

/** `COMPLETION_STATUS_KHR`, of KHR_parallel_shader_compile: a status query that doesn't wait for the driver. */
const COMPLETION_STATUS_KHR = 0x91b1;

/** Animation frames stop in a hidden tab, so the poll also wakes on a timer this often. */
const HIDDEN_POLL_MS = 50;

/**
 * A vertex and a fragment stage whose compiles and link are issued but not
 * checked. `finishLink` checks it once `whenLinked` says it can be.
 */
export type Link = {
	readonly program: WebGLProgram;
	/** The stages' shaders, vertex first, each with the source it was compiled from. */
	readonly stages: readonly { readonly shader: WebGLShader; readonly source: string }[];
	readonly fragmentSource: string;
};

/**
 * Issues the compiles and the link of a vertex and a fragment stage, without
 * waiting for the driver. Nothing is checked until `finishLink`.
 */
export function issueLink(
	gl: WebGL2RenderingContext,
	vertexSource: string,
	fragmentSource: string,
): Link {
	const vertex = issueStage(gl, gl.VERTEX_SHADER, vertexSource);
	const fragment = issueStage(gl, gl.FRAGMENT_SHADER, fragmentSource);
	const program = created(gl.createProgram(), "a WebGL program");
	gl.attachShader(program, vertex);
	gl.attachShader(program, fragment);
	gl.linkProgram(program);
	return {
		program,
		stages: [
			{ shader: vertex, source: vertexSource },
			{ shader: fragment, source: fragmentSource },
		],
		fragmentSource,
	};
}

/**
 * Compiles and links a vertex and a fragment stage; a failure throws a `ProgramError` over the stage's
 * source. The internal passes (mips, media, present) use it too, so their failures are the same kind.
 */
export function linkProgram(
	gl: WebGL2RenderingContext,
	vertexSource: string,
	fragmentSource: string,
): WebGLProgram {
	return finishLink(gl, issueLink(gl, vertexSource, fragmentSource));
}

/**
 * Checks a link and returns its program. Call it once `whenLinked` has run its
 * callback: the status queries then don't wait on the driver. Throws a
 * `ProgramError` for the first stage that failed, then for the link, and
 * deletes what the link made in either case.
 */
export function finishLink(gl: WebGL2RenderingContext, link: Link): WebGLProgram {
	for (const { shader, source } of link.stages) {
		if (gl.getShaderParameter(shader, gl.COMPILE_STATUS)) continue;
		const log = gl.getShaderInfoLog(shader) ?? "";
		discardLink(gl, link);
		throw new ProgramError(glslDiagnostics(log), source);
	}
	if (gl.getProgramParameter(link.program, gl.LINK_STATUS)) {
		for (const { shader } of link.stages) gl.deleteShader(shader);
		return link.program;
	}
	const log = gl.getProgramInfoLog(link.program) ?? "";
	discardLink(gl, link);
	throw new ProgramError(glslDiagnostics(log), link.fragmentSource);
}

/**
 * Calls `then` once `link` can be finished without waiting on the driver.
 * Without KHR_parallel_shader_compile that's the next microtask: every link
 * issued in the same task is then in flight before any is checked. With it,
 * the completion status is polled on animation frames and on a timer, since
 * a hidden tab gets no frames and the compile still has to finish.
 */
export function whenLinked(
	gl: WebGL2RenderingContext,
	link: Link,
	parallel: boolean,
	then: () => void,
): void {
	if (!parallel) {
		queueMicrotask(then);
		return;
	}
	pollUntil(() => isComplete(gl, link), then);
}

function issueStage(gl: WebGL2RenderingContext, type: GLenum, source: string): WebGLShader {
	const shader = gl.createShader(type);
	if (!shader) throw new Error("Couldn't create a WebGL shader.");
	gl.shaderSource(shader, source);
	gl.compileShader(shader);
	return shader;
}

function discardLink(gl: WebGL2RenderingContext, link: Link) {
	for (const { shader } of link.stages) gl.deleteShader(shader);
	gl.deleteProgram(link.program);
}

/** Whether every stage and the link have completed, or never will: a lost context answers no query. */
function isComplete(gl: WebGL2RenderingContext, link: Link): boolean {
	return (
		gl.isContextLost() ||
		(link.stages.every(({ shader }) => gl.getShaderParameter(shader, COMPLETION_STATUS_KHR)) &&
			Boolean(gl.getProgramParameter(link.program, COMPLETION_STATUS_KHR)))
	);
}

/**
 * Runs `then` once `done` returns true, checking on the next animation frame
 * or, if that doesn't come first, on a timer. Whichever wakes first cancels the other.
 */
function pollUntil(done: () => boolean, then: () => void) {
	let frame: number | undefined;
	let timer: ReturnType<typeof setTimeout> | undefined;
	const wake = () => {
		if (frame !== undefined) cancelAnimationFrame(frame);
		if (timer !== undefined) clearTimeout(timer);
		frame = undefined;
		timer = undefined;
		if (done()) {
			then();
			return;
		}
		frame = requestAnimationFrame(wake);
		timer = setTimeout(wake, HIDDEN_POLL_MS);
	};
	wake();
}
