import { describe, expect, it } from "bun:test";

import { ProgramError } from "../backend";
import { finishLink, issueLink, type Link, whenLinked } from "./shader";

const VERTEX_SHADER = 0x8b31;
const FRAGMENT_SHADER = 0x8b30;
const COMPILE_STATUS = 0x8b81;
const LINK_STATUS = 0x8b82;
const COMPLETION_STATUS_KHR = 0x91b1;

type FakeShader = { type: number; source: string };
type FakeProgram = { shaders: FakeShader[] };

/**
 * A WebGL2 context for the link path. A stage whose source contains `ERROR`
 * fails to compile, and a program with a stage that fails is not linked. Its
 * completion status is false for the first `pendingQueries` queries of each
 * link, to stand in for a driver that compiles in the background.
 */
function fakeGl(pendingQueries = 0, lost = false) {
	const shaders = new Map<number, FakeShader & { compiled: boolean }>();
	const programs = new Map<number, FakeProgram & { linked: boolean }>();
	const pending = new Map<number, number>();
	let next = 1;
	const gl = {
		VERTEX_SHADER,
		FRAGMENT_SHADER,
		COMPILE_STATUS,
		LINK_STATUS,
		isContextLost: () => lost,
		createShader(type: number) {
			const id = next++;
			shaders.set(id, { type, source: "", compiled: false });
			return { id } as unknown as WebGLShader;
		},
		shaderSource(shader: WebGLShader, source: string) {
			const entry = shaders.get(idOf(shader));
			if (entry) entry.source = source;
		},
		compileShader(shader: WebGLShader) {
			const entry = shaders.get(idOf(shader));
			if (entry) entry.compiled = !entry.source.includes("ERROR");
		},
		getShaderParameter(shader: WebGLShader, pname: number) {
			const entry = shaders.get(idOf(shader));
			if (pname === COMPLETION_STATUS_KHR) return ready(idOf(shader));
			return entry?.compiled ?? false;
		},
		getShaderInfoLog(shader: WebGLShader) {
			const entry = shaders.get(idOf(shader));
			return entry?.source.includes("ERROR")
				? "ERROR: 0:3: 'x' : undeclared identifier\n"
				: "";
		},
		deleteShader(shader: WebGLShader) {
			shaders.delete(idOf(shader));
		},
		createProgram() {
			const id = next++;
			programs.set(id, { shaders: [], linked: false });
			return { id } as unknown as WebGLProgram;
		},
		attachShader(program: WebGLProgram, shader: WebGLShader) {
			const entry = programs.get(idOf(program));
			const found = shaders.get(idOf(shader));
			if (entry && found) entry.shaders.push(found);
		},
		linkProgram(program: WebGLProgram) {
			const entry = programs.get(idOf(program));
			if (entry)
				entry.linked = entry.shaders.every(
					(s) => s.source !== "" && !s.source.includes("ERROR"),
				);
		},
		getProgramParameter(program: WebGLProgram, pname: number) {
			if (pname === COMPLETION_STATUS_KHR) return ready(idOf(program));
			return programs.get(idOf(program))?.linked ?? false;
		},
		getProgramInfoLog(): string {
			return "";
		},
		deleteProgram(program: WebGLProgram) {
			programs.delete(idOf(program));
		},
	};
	/** Counts a query against a link's pending queries; the status is ready once they're used up. */
	function ready(id: number): boolean {
		const left = pending.get(id) ?? pendingQueries;
		if (left > 0) {
			pending.set(id, left - 1);
			return false;
		}
		return true;
	}
	return {
		gl: gl as unknown as WebGL2RenderingContext,
		shaderCount: () => shaders.size,
		programCount: () => programs.size,
	};
}

function idOf(object: unknown): number {
	return (object as { id: number }).id;
}

const VERTEX = "void main() {}";
const FRAGMENT = "void main() {}";

describe("linking several programs", () => {
	it("fails the program with the compile error and only that one", async () => {
		const { gl, shaderCount, programCount } = fakeGl();
		const sources = [
			[VERTEX, FRAGMENT],
			[VERTEX, "ERROR fragment"],
			[VERTEX, FRAGMENT],
		] as const;
		const links = sources.map(([v, f]) => issueLink(gl, v, f));
		const results = await Promise.all(
			links.map(
				(link) =>
					new Promise<WebGLProgram | ProgramError>((resolve) => {
						whenLinked(gl, link, false, () => {
							try {
								resolve(finishLink(gl, link));
							} catch (error) {
								resolve(error as ProgramError);
							}
						});
					}),
			),
		);
		expect(results[0]).toBeDefined();
		expect(results[2]).toBeDefined();
		const failed = results[1];
		expect(failed).toBeInstanceOf(ProgramError);
		if (!(failed instanceof ProgramError)) throw new Error("expected a ProgramError");
		expect(failed.diagnostics).toEqual([{ message: "'x' : undeclared identifier", line: 3 }]);
		expect(failed.code).toBe("ERROR fragment");
		// The failed link's shaders and program are gone, and the two good programs' shaders are
		// deleted once linked: two programs remain.
		expect(programCount()).toBe(2);
		expect(shaderCount()).toBe(0);
	});

	it("finishes a compile on a hidden tab, where animation frames don't come", async () => {
		const frames = globalThis as unknown as Record<string, unknown>;
		const saved = {
			requestAnimationFrame: frames.requestAnimationFrame,
			cancelAnimationFrame: frames.cancelAnimationFrame,
		};
		// No frame is ever delivered, so only the timer can finish the link.
		frames.requestAnimationFrame = () => 1;
		frames.cancelAnimationFrame = () => undefined;
		try {
			const { gl } = fakeGl(3);
			const link: Link = issueLink(gl, VERTEX, FRAGMENT);
			const done = new Promise<void>((resolve) => {
				whenLinked(gl, link, true, resolve);
			});
			await done;
			expect(finishLink(gl, link)).toBeDefined();
		} finally {
			frames.requestAnimationFrame = saved.requestAnimationFrame;
			frames.cancelAnimationFrame = saved.cancelAnimationFrame;
		}
	});

	it("serves every waiting link with one poll, not one wake-up each", async () => {
		const frames = globalThis as unknown as Record<string, unknown>;
		const saved = {
			requestAnimationFrame: frames.requestAnimationFrame,
			cancelAnimationFrame: frames.cancelAnimationFrame,
			setTimeout: frames.setTimeout,
		};
		let wakeUps = 0;
		frames.requestAnimationFrame = () => {
			wakeUps++;
			return 1;
		};
		frames.cancelAnimationFrame = () => undefined;
		const timer = saved.setTimeout as typeof setTimeout;
		frames.setTimeout = (callback: () => void, ms: number) => {
			wakeUps++;
			return timer(callback, ms);
		};
		try {
			const { gl } = fakeGl(3);
			const links = Array.from({ length: 20 }, () => issueLink(gl, VERTEX, FRAGMENT));
			await Promise.all(
				links.map(
					(link) =>
						new Promise<void>((resolve) => {
							whenLinked(gl, link, true, resolve);
						}),
				),
			);
			// Each link needs several checks: one wake-up per link would be far more than this.
			expect(wakeUps).toBeLessThan(links.length);
			for (const link of links) expect(finishLink(gl, link)).toBeDefined();
		} finally {
			frames.requestAnimationFrame = saved.requestAnimationFrame;
			frames.cancelAnimationFrame = saved.cancelAnimationFrame;
			frames.setTimeout = saved.setTimeout;
		}
	});

	it("sees a compile that ends in the first milliseconds by a message, before any frame or timer", async () => {
		const frames = globalThis as unknown as Record<string, unknown>;
		const saved = {
			requestAnimationFrame: frames.requestAnimationFrame,
			cancelAnimationFrame: frames.cancelAnimationFrame,
		};
		let frameRequests = 0;
		frames.requestAnimationFrame = () => {
			frameRequests++;
			return 1;
		};
		frames.cancelAnimationFrame = () => undefined;
		try {
			const { gl } = fakeGl(2);
			const link = issueLink(gl, VERTEX, FRAGMENT);
			const started = performance.now();
			await new Promise<void>((resolve) => {
				whenLinked(gl, link, true, resolve);
			});
			expect(performance.now() - started).toBeLessThan(40);
			expect(frameRequests).toBe(0);
			expect(finishLink(gl, link)).toBeDefined();
		} finally {
			frames.requestAnimationFrame = saved.requestAnimationFrame;
			frames.cancelAnimationFrame = saved.cancelAnimationFrame;
		}
	});

	it("stops waiting for a context that was lost, whose compiles never complete", async () => {
		const { gl } = fakeGl(Number.POSITIVE_INFINITY, true);
		await new Promise<void>((resolve) => {
			whenLinked(gl, issueLink(gl, VERTEX, FRAGMENT), true, resolve);
		});
	});
});
