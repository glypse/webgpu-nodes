import type { SamplerAddress, SamplerFilter } from "$core";

import { created } from "./context";

/** WebGL sampler objects, one per filter and address mode. */
export class SamplerCache {
	private samplers = new Map<string, WebGLSampler>();

	constructor(private readonly gl: WebGL2RenderingContext) {}

	get(filter: SamplerFilter, address: SamplerAddress): WebGLSampler {
		const key = `${filter}|${address}`;
		const known = this.samplers.get(key);
		if (known) return known;
		const gl = this.gl;
		const sampler = created(gl.createSampler(), "a WebGL sampler");
		const linear = filter === "linear";
		// The mip filter follows the min filter.
		gl.samplerParameteri(sampler, gl.TEXTURE_MAG_FILTER, linear ? gl.LINEAR : gl.NEAREST);
		gl.samplerParameteri(
			sampler,
			gl.TEXTURE_MIN_FILTER,
			linear ? gl.LINEAR_MIPMAP_LINEAR : gl.NEAREST_MIPMAP_NEAREST,
		);
		const wrap =
			address === "clamp"
				? gl.CLAMP_TO_EDGE
				: address === "repeat"
					? gl.REPEAT
					: gl.MIRRORED_REPEAT;
		gl.samplerParameteri(sampler, gl.TEXTURE_WRAP_S, wrap);
		gl.samplerParameteri(sampler, gl.TEXTURE_WRAP_T, wrap);
		this.samplers.set(key, sampler);
		return sampler;
	}

	destroy() {
		for (const sampler of this.samplers.values()) this.gl.deleteSampler(sampler);
		this.samplers.clear();
	}
}
