import { ProgramError } from "../backend";
import { created } from "./context";
import { glslDiagnostics } from "./diagnostics";
import { soon } from "./soon";

/** `COMPLETION_STATUS_KHR`, of KHR_parallel_shader_compile: a status query that doesn't wait for the driver. */
const COMPLETION_STATUS_KHR = 0x91b1;

/** A check that has waited this long is polled on frames and timers, not messages. */
const FAST_POLL_MS = 8;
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
	whenDone(() => isComplete(gl, link), then);
}

function issueStage(gl: WebGL2RenderingContext, type: GLenum, source: string): WebGLShader {
	const shader = gl.createShader(type);
	if (!shader) throw new Error("Couldn't create a WebGL shader.");
	gl.shaderSource(shader, source);
	gl.compileShader(shader);
	return shader;
}

/** Deletes what an issued link made, without checking it. */
export function discardLink(gl: WebGL2RenderingContext, link: Link) {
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

/** A check waiting for its work to complete, and when it started waiting. */
type Waiter = { done: () => boolean; then: () => void; since: number };

/** The checks waiting for work, all served by one poll. */
const waiting = new Set<Waiter>();
/** The next poll while one is scheduled: cancelling it stops its wake-up. */
let armed: { cancel: () => void } | undefined;
/** Whether a poll is running, so the checks it calls can add waiters without scheduling another. */
let polling = false;

/**
 * Runs `then` once `done` returns true. Each poll checks every waiter, so any number of programs
 * compiling at once cost one wake-up, not one each. While the oldest waiter is younger than
 * `FAST_POLL_MS` the poll is a message, so a compile that ends just after a check is seen within
 * the message's turn; after that it waits for an animation frame or a timer, whichever comes first.
 * A hidden tab gets no frames, so the timer is what finishes its compiles.
 */
function whenDone(done: () => boolean, then: () => void): void {
	waiting.add({ done, then, since: performance.now() });
	if (!armed && !polling) arm();
}

/** Schedules the next poll: a message while the oldest waiter is young, else a frame or a timer. */
function arm(): void {
	if (waiting.size === 0) return;
	let oldest = Number.POSITIVE_INFINITY;
	for (const waiter of waiting) oldest = Math.min(oldest, waiter.since);
	if (performance.now() - oldest < FAST_POLL_MS) {
		let live = true;
		soon(() => {
			if (!live) return;
			armed = undefined;
			poll();
		});
		armed = {
			cancel: () => {
				live = false;
			},
		};
		return;
	}
	const frame = requestAnimationFrame(wake);
	const timer = setTimeout(wake, HIDDEN_POLL_MS);
	function wake() {
		armed?.cancel();
		armed = undefined;
		poll();
	}
	armed = {
		cancel: () => {
			cancelAnimationFrame(frame);
			clearTimeout(timer);
		},
	};
}

/** Checks every waiter, calls the finished ones, and schedules the next poll for the rest. */
function poll() {
	const finished: Waiter[] = [];
	polling = true;
	try {
		for (const waiter of waiting) {
			if (!waiter.done()) continue;
			waiting.delete(waiter);
			finished.push(waiter);
		}
		for (const waiter of finished) waiter.then();
	} finally {
		polling = false;
	}
	if (!armed) arm();
}
