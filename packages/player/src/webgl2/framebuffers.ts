import { created } from "./context";
import type { GlTexture } from "./texture";

/**
 * Framebuffers drawing into a set of textures, one colour attachment each, made
 * once per set. The bound state is left to the caller.
 */
export class Framebuffers {
	private entries = new Map<
		string,
		{ framebuffer: WebGLFramebuffer; targets: readonly GlTexture[] }
	>();
	private ids = new WeakMap<GlTexture, number>();
	private nextId = 0;

	constructor(private readonly gl: WebGL2RenderingContext) {}

	/** The framebuffer whose colour attachments are `targets`, in order, at level 0. */
	of(targets: readonly GlTexture[]): WebGLFramebuffer {
		const key = targets.map((target) => this.idOf(target)).join(",");
		const known = this.entries.get(key);
		if (known) return known.framebuffer;
		const gl = this.gl;
		const framebuffer = created(gl.createFramebuffer(), "a WebGL framebuffer");
		gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
		targets.forEach((target, i) => {
			gl.framebufferTexture2D(
				gl.FRAMEBUFFER,
				gl.COLOR_ATTACHMENT0 + i,
				gl.TEXTURE_2D,
				target.native,
				0,
			);
		});
		gl.drawBuffers(targets.map((_, i) => gl.COLOR_ATTACHMENT0 + i));
		const status = gl.checkFramebufferStatus(gl.FRAMEBUFFER);
		gl.bindFramebuffer(gl.FRAMEBUFFER, null);
		if (status !== gl.FRAMEBUFFER_COMPLETE) {
			gl.deleteFramebuffer(framebuffer);
			throw new Error(
				`A framebuffer of ${String(targets.length)} textures is incomplete (status 0x${status.toString(16)}).`,
			);
		}
		this.entries.set(key, { framebuffer, targets });
		return framebuffer;
	}

	/** Delete the framebuffers drawing into `texture`, which is being deleted. */
	forget(texture: GlTexture) {
		for (const [key, entry] of this.entries) {
			if (!entry.targets.includes(texture)) continue;
			this.gl.deleteFramebuffer(entry.framebuffer);
			this.entries.delete(key);
		}
	}

	destroy() {
		for (const { framebuffer } of this.entries.values()) this.gl.deleteFramebuffer(framebuffer);
		this.entries.clear();
	}

	private idOf(target: GlTexture): number {
		let id = this.ids.get(target);
		if (id === undefined) this.ids.set(target, (id = this.nextId++));
		return id;
	}
}
