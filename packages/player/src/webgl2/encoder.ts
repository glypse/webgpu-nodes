import type { BlockBuffer, Draw, Encoder, PresentOptions, Surface, Texture } from "../backend";
import { GlBlockBuffer, writeBlocks } from "./blocks";
import type { GlContext } from "./context";
import { GL_FORMATS } from "./formats";
import type { MipGenerator } from "./mips";
import type { Presenter } from "./present";
import { GlDraw } from "./program";
import { GlSurface } from "./surface";
import { GlTexture, glTextureOf } from "./texture";
import type { GlFrameTiming } from "./timer";

type Command =
	| { kind: "draw"; draw: GlDraw }
	| { kind: "drawSurface"; draw: GlDraw; surface: GlSurface }
	| { kind: "mips"; texture: GlTexture }
	| {
			kind: "present";
			source: GlTexture;
			target: GlTexture | GlSurface;
			options: PresentOptions;
	  };

const CLEAR_FLOAT = new Float32Array(4);
const CLEAR_INT = new Int32Array(4);
const CLEAR_UINT = new Uint32Array(4);

/**
 * Records one frame's commands. WebGL2 has no command buffers, so they run in
 * order when the encoder is submitted, after its uploads.
 */
export class GlEncoder implements Encoder {
	private commands: Command[] = [];
	private uploads: { blocks: GlBlockBuffer; bytes: Uint8Array }[] = [];

	constructor(
		private readonly ctx: GlContext,
		private readonly tools: { mips: MipGenerator; presenter: Presenter },
		private readonly timing: GlFrameTiming | undefined,
	) {}

	dispatch(): void {
		throw new Error("WebGL 2 can't run compute passes; the project needs WebGPU.");
	}

	draw(draw: Draw) {
		if (!(draw instanceof GlDraw)) throw new Error("The draw isn't a WebGL 2 draw.");
		this.commands.push({ kind: "draw", draw });
	}

	drawSurface(draw: Draw, surface: Surface) {
		if (!(draw instanceof GlDraw) || draw.direct === undefined)
			throw new Error("The draw isn't a direct WebGL 2 draw.");
		if (!(surface instanceof GlSurface))
			throw new Error("The surface isn't a WebGL 2 surface.");
		this.commands.push({ kind: "drawSurface", draw, surface });
	}

	discard() {
		this.uploads = [];
	}

	upload(blocks: BlockBuffer, bytes: Uint8Array) {
		if (!(blocks instanceof GlBlockBuffer))
			throw new Error("The blocks aren't a WebGL 2 buffer.");
		this.uploads.push({ blocks, bytes });
	}

	generateMips(texture: Texture) {
		this.commands.push({ kind: "mips", texture: glTextureOf(texture) });
	}

	present(source: Texture, target: Texture | Surface, options: PresentOptions) {
		this.commands.push({
			kind: "present",
			source: glTextureOf(source),
			target: presentTargetOf(target),
			options,
		});
	}

	/** Run the recorded commands. Called by the backend's `submit`. */
	run() {
		const { gl, vertexArray } = this.ctx;
		for (const { blocks, bytes } of this.uploads) writeBlocks(gl, blocks, bytes);
		gl.bindVertexArray(vertexArray);
		this.timing?.startQuery();
		for (const command of this.commands) {
			// Commands may bind their own vertex array, so ours is bound before each.
			gl.bindVertexArray(vertexArray);
			switch (command.kind) {
				case "draw":
					this.runDraw(command.draw);
					break;
				case "drawSurface":
					this.runDirect(command.draw, command.surface);
					break;
				case "mips": {
					const { texture } = command;
					this.tools.mips.generate(
						texture.native,
						texture.format,
						texture.width,
						texture.height,
						texture.mipLevelCount,
					);
					break;
				}
				case "present":
					this.runPresent(command.source, command.target, command.options);
					break;
			}
		}
		this.timing?.stopQuery();
		gl.bindFramebuffer(gl.FRAMEBUFFER, null);
	}

	private runDraw(draw: GlDraw) {
		const { gl, framebuffers } = this.ctx;
		const first = draw.targets[0];
		if (!first) throw new Error("A draw needs a target.");
		gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffers.of(draw.targets));
		gl.viewport(0, 0, first.width, first.height);
		clearTargets(this.ctx, draw.targets);
		draw.instance.bind(draw);
		gl.drawArrays(gl.TRIANGLES, 0, 3);
	}

	/**
	 * Draws straight into the canvas, encoded for the surface, and copies the picture
	 * to the surface mirrored: the program's rows are as it drew them, not as a present's.
	 */
	private runDirect(draw: GlDraw, target: GlSurface) {
		const { direct } = draw;
		if (direct === undefined) throw new Error("The draw isn't direct.");
		const { gl, canvas } = this.ctx;
		const { width, height } = target.canvas;
		// As for a present: the canvas only grows, and the surface is drawn in its bottom left corner.
		if (canvas.width < width) canvas.width = width;
		if (canvas.height < height) canvas.height = height;
		gl.drawingBufferColorSpace = direct.colorSpace;
		gl.bindFramebuffer(gl.FRAMEBUFFER, null);
		gl.viewport(0, 0, width, height);
		draw.instance.bind(draw);
		gl.drawArrays(gl.TRIANGLES, 0, 3);
		target.copyFrom(canvas, width, height, true);
	}

	private runPresent(source: GlTexture, target: GlTexture | GlSurface, options: PresentOptions) {
		const { gl, framebuffers, canvas } = this.ctx;
		if (target instanceof GlSurface) {
			// The canvas only grows, so surfaces of different sizes don't reallocate it on every
			// present: a surface is drawn into the bottom left corner and copied from there.
			const { width, height } = target.canvas;
			if (canvas.width < width) canvas.width = width;
			if (canvas.height < height) canvas.height = height;
			gl.drawingBufferColorSpace = options.colorSpace;
			this.tools.presenter.encode(
				source,
				{ framebuffer: null, width, height, flip: true },
				options,
			);
			target.copyFrom(canvas, width, height);
			return;
		}
		this.tools.presenter.encode(
			source,
			{
				framebuffer: framebuffers.of([target]),
				width: target.width,
				height: target.height,
				flip: false,
			},
			options,
		);
	}
}

function presentTargetOf(target: Texture | Surface): GlTexture | GlSurface {
	if (target instanceof GlSurface || target instanceof GlTexture) return target;
	throw new Error("The target isn't a WebGL 2 target.");
}

/** Clears each target's colour to zero before a draw writes it. */
function clearTargets(ctx: GlContext, targets: readonly GlTexture[]) {
	const { gl } = ctx;
	targets.forEach((target, i) => {
		switch (GL_FORMATS[target.format].scalar) {
			case "float":
				gl.clearBufferfv(gl.COLOR, i, CLEAR_FLOAT);
				break;
			case "sint":
				gl.clearBufferiv(gl.COLOR, i, CLEAR_INT);
				break;
			case "uint":
				gl.clearBufferuiv(gl.COLOR, i, CLEAR_UINT);
				break;
		}
	});
}
