/**
 * The page the direct-canvas tests draw on: one renderer, and for each export the old path and the
 * direct path, each into a canvas of its own, read back in the page. Every `drawSurface` the
 * encoders record is counted in `directDraws`, so a run shows whether the direct path ran.
 */
import type { ColorSpace } from "$core";
import {
	type Backend,
	CanvasTarget,
	loadProject,
	readPixels,
	Renderer,
	type Size,
	WebGl2Backend,
	WebGpuBackend,
} from "$player";

/** The canvas each draw is presented to: small, so a page reads it quickly, and not square. */
const SIZE: Size = { width: 96, height: 64 };
const FRAME = { time: 0.5, delta: 1 / 60, frame: 30 };

/** What a page run measured: the largest step between the old path and the direct one, and what ran. */
export type Compared = {
	project: string;
	able: boolean;
	oldDraws: number;
	directDraws: number;
	max: number;
	differ: number;
	nonzero: number;
	of: number;
};

/** Counts the direct draws the encoders record, for `compare` and `readback` to read. */
const page = { directDraws: 0 };

/**
 * Counts the direct draws an encoder records. Encoders share one prototype, so this patches it once;
 * an encoder made only to find the prototype is never submitted.
 */
let counted = false;
function countDirectDraws(backend: Backend) {
	if (counted) return;
	counted = true;
	const proto = Object.getPrototypeOf(backend.createEncoder()) as {
		drawSurface: (...args: unknown[]) => void;
	};
	const drawSurface = proto.drawSurface;
	proto.drawSurface = function (this: unknown, ...args: unknown[]) {
		page.directDraws += 1;
		Reflect.apply(drawSurface, this, args);
	};
}

/** The pixels of `canvas` as they are stored: premultiplied, 8 bits a channel, rows top down. */
function pixelsOf(canvas: HTMLCanvasElement): Uint8ClampedArray {
	const copy = document.createElement("canvas");
	copy.width = canvas.width;
	copy.height = canvas.height;
	const context = copy.getContext("2d", { willReadFrequently: true });
	if (!context) throw new Error("no 2D context to read a canvas with");
	// Over opaque black, the premultiplied pixels come out as they are. Read straight, a pixel's
	// colour is divided by its alpha, which magnifies a difference of one step at low alpha.
	context.fillStyle = "#000";
	context.fillRect(0, 0, copy.width, copy.height);
	context.drawImage(canvas, 0, 0);
	return context.getImageData(0, 0, canvas.width, canvas.height).data;
}

/**
 * Draws `project` at each of `sizes` in turn, into a canvas of its own: directly when asked. Resolves
 * with whether the plan could draw directly, the direct draws made, and the canvas's last pixels.
 */
async function draw(
	backend: Backend,
	renderer: Renderer,
	project: string,
	direct: boolean,
	sizes: readonly Size[],
	colour?: Colour,
) {
	const loaded = await loadProject(`/${project}.bin`, "/player-core.wasm");
	const compiled = colour?.compiled ?? loaded.meta.colorSpace;
	const plan = await renderer.compile(
		{ ...loaded.plan, player: loaded.core, sources: {} },
		direct ? { direct: { colorSpace: compiled, premultiply: true } } : {},
	);
	const able = plan.direct;
	const canvas = document.createElement("canvas");
	const target = new CanvasTarget(renderer, canvas);
	page.directDraws = 0;
	for (const size of sizes) {
		target.configure(size, colour?.target ?? loaded.meta.colorSpace);
		await target.render(plan, FRAME);
		await backend.done();
	}
	const draws = page.directDraws;
	const pixels = pixelsOf(canvas);
	target.destroy();
	plan.destroy();
	return { able, draws, pixels };
}

/**
 * A colour case: the plan compiled for a canvas in `compiled` (its direct variant made then), and
 * the canvas drawn in `target`. Without one, both are the project's own colour space.
 */
type Colour = { compiled: ColorSpace; target: ColorSpace };

/** Each channel's largest step apart, and how many channels differ at all. */
function differenceOf(a: Uint8ClampedArray, b: Uint8ClampedArray) {
	let max = 0;
	let differ = 0;
	let nonzero = 0;
	for (let i = 0; i < a.length; i++) {
		const d = Math.abs((a[i] ?? 0) - (b[i] ?? 0));
		if (d > max) max = d;
		if (d > 0) differ += 1;
		if ((a[i] ?? 0) > 0) nonzero += 1;
	}
	return { max, differ, nonzero };
}

async function backendOf(): Promise<Backend> {
	const kind = new URLSearchParams(location.search).get("renderer");
	if (kind === "webgl2") return WebGl2Backend.create();
	return WebGpuBackend.create();
}

async function compare(
	project: string,
	sizes: Size[] = [SIZE],
	colour?: Colour,
): Promise<Compared> {
	const backend = await backendOf();
	countDirectDraws(backend);
	const renderer = new Renderer(backend);
	const old = await draw(backend, renderer, project, false, sizes, colour);
	const direct = await draw(backend, renderer, project, true, sizes, colour);
	return {
		project,
		able: direct.able,
		oldDraws: old.draws,
		directDraws: direct.draws,
		of: old.pixels.length,
		...differenceOf(old.pixels, direct.pixels),
	};
}

/**
 * A frame drawn to the canvas, and the same frame read back from the plan's target, against the same
 * two on the old path. The readback's pixels are the target's, straight, from its texture.
 */
async function readback(project: string): Promise<Compared> {
	const backend = await backendOf();
	countDirectDraws(backend);
	const renderer = new Renderer(backend);
	const pixelsAfter = async (direct: boolean) => {
		const loaded = await loadProject(`/${project}.bin`, "/player-core.wasm");
		const plan = await renderer.compile(
			{ ...loaded.plan, player: loaded.core, sources: {} },
			direct ? { direct: { colorSpace: loaded.meta.colorSpace, premultiply: true } } : {},
		);
		const able = plan.direct;
		const canvas = document.createElement("canvas");
		const target = new CanvasTarget(renderer, canvas);
		target.configure(SIZE, loaded.meta.colorSpace);
		page.directDraws = 0;
		await target.render(plan, FRAME);
		const draws = page.directDraws;
		const pixels = await readPixels(renderer, plan, FRAME, SIZE, loaded.meta.colorSpace);
		target.destroy();
		plan.destroy();
		return { able, draws, pixels };
	};
	const old = await pixelsAfter(false);
	const direct = await pixelsAfter(true);
	return {
		project,
		able: direct.able,
		oldDraws: old.draws,
		directDraws: direct.draws,
		of: old.pixels.length,
		...differenceOf(old.pixels, direct.pixels),
	};
}

/**
 * The compile of a plan whose last program is broken, with or without direct drawing: the error
 * it raises, which must be the same with and without.
 */
async function brokenError(backend: Backend, renderer: Renderer, project: string, direct: boolean) {
	const loaded = await loadProject(`/${project}.bin`, "/player-core.wasm");
	const last = loaded.plan.passes.findLast((p) => p.kind === "render");
	if (last?.kind !== "render") throw new Error("the project has no render pass");
	last.program.code = "fn broken( {";
	if (last.program.glsl && !("error" in last.program.glsl)) {
		last.program.glsl.fragmentSource = "void main( {";
	}
	try {
		await renderer.compile(
			{ ...loaded.plan, player: loaded.core, sources: {} },
			direct ? { direct: { colorSpace: loaded.meta.colorSpace, premultiply: true } } : {},
		);
		return { message: "compiled" };
	} catch (error) {
		const failure = error as { name: string; message: string; code?: string };
		return { name: failure.name, message: failure.message, code: failure.code ?? "" };
	}
}

/** The errors of a broken program compiled as before, and with a direct variant. */
async function broken(project: string) {
	const backend = await backendOf();
	const renderer = new Renderer(backend);
	return {
		plain: await brokenError(backend, renderer, project, false),
		direct: await brokenError(backend, renderer, project, true),
	};
}

Object.assign(window, { compare, readback, broken });
