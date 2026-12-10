import type { TextureFormat } from "$core";

import type { Texture } from "../backend";

export type GlTextureInfo = {
	width: number;
	height: number;
	format: TextureFormat;
	mipLevelCount: number;
};

/** A texture the WebGL2 backend made, with the WebGL texture it wraps. */
export class GlTexture implements Texture {
	private destroyed = false;

	constructor(
		private readonly gl: WebGL2RenderingContext,
		readonly native: WebGLTexture,
		readonly info: GlTextureInfo,
		private readonly onDestroy: (texture: GlTexture) => void,
	) {}

	get width(): number {
		return this.info.width;
	}

	get height(): number {
		return this.info.height;
	}

	get format(): TextureFormat {
		return this.info.format;
	}

	get mipLevelCount(): number {
		return this.info.mipLevelCount;
	}

	destroy() {
		if (this.destroyed) return;
		this.destroyed = true;
		this.onDestroy(this);
		this.gl.deleteTexture(this.native);
	}
}

/** The WebGL2 texture behind a backend texture; only this backend's textures can be drawn with it. */
export function glTextureOf(texture: Texture): GlTexture {
	if (!(texture instanceof GlTexture)) throw new Error("The texture isn't a WebGL 2 texture.");
	return texture;
}
