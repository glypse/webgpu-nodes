import type { FrameTimer, FrameTiming } from "../backend";
import { created } from "./context";

/** Frames timed at once; a frame begun while all are pending isn't timed. */
const MAX_PENDING = 4;

/** The constants of `EXT_disjoint_timer_query_webgl2` that timing uses. */
export type TimerExtension = {
	readonly TIME_ELAPSED_EXT: GLenum;
	readonly GPU_DISJOINT_EXT: GLenum;
};

/** The timer of a context, or none when it lacks `EXT_disjoint_timer_query_webgl2`. */
export function glFrameTimer(gl: WebGL2RenderingContext): FrameTimer | undefined {
	const ext = gl.getExtension("EXT_disjoint_timer_query_webgl2") as TimerExtension | null;
	return ext ? new GlTimer(gl, ext) : undefined;
}

/** Times frames on the GPU with `EXT_disjoint_timer_query_webgl2`. */
export class GlTimer implements FrameTimer {
	private pending = 0;

	constructor(
		private readonly gl: WebGL2RenderingContext,
		private readonly ext: TimerExtension,
	) {}

	begin(): GlFrameTiming | undefined {
		if (this.pending >= MAX_PENDING) return undefined;
		this.pending += 1;
		return new GlFrameTiming(this.gl, this.ext, () => {
			this.pending -= 1;
		});
	}
}

/** One frame's timing: a query spanning the commands of its encoder. */
export class GlFrameTiming implements FrameTiming {
	private query: WebGLQuery | undefined;

	constructor(
		private readonly gl: WebGL2RenderingContext,
		private readonly ext: TimerExtension,
		private readonly onDone: () => void,
	) {}

	/** Start the query; the encoder calls this when it submits. */
	startQuery() {
		if (this.query) return;
		const query = created(this.gl.createQuery(), "a WebGL query");
		this.query = query;
		this.gl.beginQuery(this.ext.TIME_ELAPSED_EXT, query);
	}

	stopQuery() {
		if (this.query) this.gl.endQuery(this.ext.TIME_ELAPSED_EXT);
	}

	/** Resolves with the frame's GPU time in seconds, or undefined when it wasn't timed or the timing is invalid. */
	async end(): Promise<number | undefined> {
		const { gl, ext, query } = this;
		try {
			if (!query) return undefined;
			while (!gl.getQueryParameter(query, gl.QUERY_RESULT_AVAILABLE)) {
				if (gl.isContextLost()) return undefined;
				await new Promise((resolve) => setTimeout(resolve, 1));
			}
			// A disjoint GPU event (a clock change, say) makes the time meaningless.
			if (gl.getParameter(ext.GPU_DISJOINT_EXT)) return undefined;
			return Number(gl.getQueryParameter(query, gl.QUERY_RESULT)) / 1e9;
		} finally {
			if (query) gl.deleteQuery(query);
			this.query = undefined;
			this.onDone();
		}
	}
}
