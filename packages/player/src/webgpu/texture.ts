import type { TextureFormat } from "$core";

import type { Texture } from "../backend";

/** A texture the WebGPU backend made, with the native texture it wraps. */
export class GpuTexture implements Texture {
	constructor(
		readonly native: GPUTexture,
		readonly info: {
			width: number;
			height: number;
			format: TextureFormat;
			mipLevelCount: number;
		},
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
		this.native.destroy();
	}
}

/** The WebGPU texture behind a backend texture; only this backend's textures can be drawn with it. */
export function nativeOf(texture: Texture): GPUTexture {
	if (!(texture instanceof GpuTexture)) throw new Error("The texture isn't a WebGPU texture.");
	return texture.native;
}
