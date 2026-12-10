import type { TextureFormat } from "$core";

import { linkProgram } from "./shader";

const VERTEX_SHADER = `#version 300 es
void main() {
	vec2 corner = vec2(float(gl_VertexID & 1) * 4.0 - 1.0, float(gl_VertexID >> 1) * 4.0 - 1.0);
	gl_Position = vec4(corner, 0.0, 1.0);
}
`;

// Texel indices come from gl_FragCoord, so the target's row 0 is the source's row 0 and no
// flip is needed. Weights are those of core's mipWeights, the same as the WebGPU shader.
const FRAGMENT_SHADER = `#version 300 es
precision highp float;
precision highp int;

uniform highp sampler2D source;
uniform int sourceLevel;

out vec4 color;

vec3 axisWeights(int i, int n) {
	if (n == 1) return vec3(1.0, 0.0, 0.0);
	if ((n & 1) == 0) return vec3(0.5, 0.5, 0.0);
	int m = n / 2;
	return vec3(float(m - i), float(m), float(i + 1)) / float(n);
}

void main() {
	ivec2 texel = ivec2(gl_FragCoord.xy);
	ivec2 size = textureSize(source, sourceLevel);
	vec3 wx = axisWeights(texel.x, size.x);
	vec3 wy = axisWeights(texel.y, size.y);
	vec4 sum = vec4(0.0);
	for (int dy = 0; dy < 3; dy++) {
		for (int dx = 0; dx < 3; dx++) {
			float weight = wx[dx] * wy[dy];
			if (weight == 0.0) continue;
			ivec2 at = min(texel * 2 + ivec2(dx, dy), size - 1);
			sum += texelFetch(source, at, sourceLevel) * weight;
		}
	}
	color = sum;
}
`;

function isInteger(format: TextureFormat): boolean {
	return format.endsWith("uint") || format.endsWith("sint");
}

/**
 * Fills the mip levels of a texture from its first level, each level a box
 * filter of the one before it, one framebuffer draw per level. Leaves the
 * framebuffer unbound and changes the program, vertex array, texture unit 0
 * binding and viewport: callers bind what they draw with. Restores the
 * texture's max level to `levels - 1`.
 */
export class MipGenerator {
	private readonly program: WebGLProgram;
	private readonly vertexArray: WebGLVertexArrayObject;
	private readonly framebuffer: WebGLFramebuffer;
	private readonly sourceUniform: WebGLUniformLocation | null;
	private readonly levelUniform: WebGLUniformLocation | null;

	constructor(private readonly gl: WebGL2RenderingContext) {
		// Float render targets need this; without it a float texture can't be filled.
		if (!gl.getExtension("EXT_color_buffer_float")) {
			throw new Error("WebGL2 needs EXT_color_buffer_float to fill float mip levels.");
		}
		this.program = linkProgram(gl, VERTEX_SHADER, FRAGMENT_SHADER);
		this.sourceUniform = gl.getUniformLocation(this.program, "source");
		this.levelUniform = gl.getUniformLocation(this.program, "sourceLevel");
		this.vertexArray = gl.createVertexArray();
		this.framebuffer = gl.createFramebuffer();
	}

	/**
	 * Fills levels 1 to `levels - 1` of `texture`, allocated with `texStorage2D`
	 * and `width` by `height` at level 0. Throws for integer formats, which core
	 * doesn't allow mip chains for.
	 */
	generate(
		texture: WebGLTexture,
		format: TextureFormat,
		width: number,
		height: number,
		levels: number,
	): void {
		if (isInteger(format)) throw new Error(`Mip chains of ${format} textures aren't defined.`);
		const gl = this.gl;
		gl.useProgram(this.program);
		gl.bindVertexArray(this.vertexArray);
		gl.activeTexture(gl.TEXTURE0);
		gl.bindTexture(gl.TEXTURE_2D, texture);
		gl.uniform1i(this.sourceUniform, 0);
		gl.bindFramebuffer(gl.FRAMEBUFFER, this.framebuffer);
		for (let level = 1; level < levels; level++) {
			// The level being drawn sits above the max level, so it isn't a feedback loop.
			// The base level stays 0: WebGL takes texelFetch's and textureSize's lod relative to it.
			gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAX_LEVEL, level - 1);
			gl.uniform1i(this.levelUniform, level - 1);
			gl.framebufferTexture2D(
				gl.FRAMEBUFFER,
				gl.COLOR_ATTACHMENT0,
				gl.TEXTURE_2D,
				texture,
				level,
			);
			gl.viewport(0, 0, Math.max(1, width >> level), Math.max(1, height >> level));
			gl.drawArrays(gl.TRIANGLES, 0, 3);
		}
		gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAX_LEVEL, Math.max(0, levels - 1));
		gl.bindFramebuffer(gl.FRAMEBUFFER, null);
	}

	destroy(): void {
		this.gl.deleteProgram(this.program);
		this.gl.deleteVertexArray(this.vertexArray);
		this.gl.deleteFramebuffer(this.framebuffer);
	}
}
