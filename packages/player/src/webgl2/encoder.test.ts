import { describe, expect, it } from "bun:test";

import type { PresentOptions } from "../backend";
import type { GlContext } from "./context";
import { GlEncoder } from "./encoder";
import type { Presenter, PresentTarget } from "./present";
import { GlSurface } from "./surface";
import { GlTexture } from "./texture";

/** A WebGL context whose every call does nothing: the encoder's presents don't read its results. */
function noopGl(): WebGL2RenderingContext {
	return new Proxy(
		{},
		{
			get: () => () => undefined,
			set: () => true,
		},
	) as WebGL2RenderingContext;
}

/** A canvas with a 2D context that records each image drawn into it. */
function fakeCanvas() {
	const drawn: unknown[][] = [];
	const context = {
		globalCompositeOperation: "source-over",
		drawImage: (...args: unknown[]) => drawn.push(args),
	};
	const canvas = {
		width: 0,
		height: 0,
		getContext: () => context,
	};
	return { canvas: canvas as unknown as HTMLCanvasElement, drawn, canvasSize: canvas };
}

/** A surface of `width` by `height`, whose canvas is the given one. */
function surfaceOf(width: number, height: number) {
	const { canvas, drawn, canvasSize } = fakeCanvas();
	canvasSize.width = width;
	canvasSize.height = height;
	const surface = new GlSurface(canvas);
	surface.configure("srgb");
	return { surface, drawn };
}

describe("presenting surfaces of different sizes", () => {
	it("grows the shared canvas and copies each surface's picture from its bottom left", () => {
		const gl = noopGl();
		const shared = fakeCanvas();
		const ctx = {
			gl,
			canvas: shared.canvas,
			vertexArray: {} as WebGLVertexArrayObject,
		} as unknown as GlContext;
		const presents: PresentTarget[] = [];
		const presenter = {
			encode: (_source: GlTexture, target: PresentTarget) => {
				presents.push(target);
			},
		} as unknown as Presenter;
		const encoder = new GlEncoder(ctx, { mips: {} as never, presenter }, undefined);
		const source = new GlTexture(
			gl,
			{},
			{ width: 160, height: 160, format: "rgba16float", mipLevelCount: 1 },
			() => undefined,
		);
		const small = surfaceOf(64, 48);
		const large = surfaceOf(160, 120);
		const options: PresentOptions = { colorSpace: "srgb", premultiply: true };

		encoder.present(source, small.surface, options);
		encoder.present(source, large.surface, options);
		encoder.present(source, small.surface, options);
		encoder.run();

		// The canvas took the largest surface's size, and never shrank for the smaller ones.
		expect([shared.canvas.width, shared.canvas.height]).toEqual([160, 120]);
		expect(presents.map((p) => [p.width, p.height])).toEqual([
			[64, 48],
			[160, 120],
			[64, 48],
		]);
		// Each copy reads the picture from the canvas' bottom left: its rows are the last ones. The
		// first copy was made before the canvas grew, so its picture is the whole canvas.
		expect(small.drawn).toEqual([
			[shared.canvas, 0, 0, 64, 48, 0, 0, 64, 48],
			[shared.canvas, 0, 72, 64, 48, 0, 0, 64, 48],
		]);
		expect(large.drawn).toEqual([[shared.canvas, 0, 0, 160, 120, 0, 0, 160, 120]]);
	});
});
