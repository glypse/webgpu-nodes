import type { PresentOptions } from "../backend";
import { SRGB_TO_DISPLAY_P3 } from "../generated/colour";
import { discardLink, finishLink, issueLink, type Link } from "./shader";
import type { GlTexture } from "./texture";

const VERTEX_SHADER = `#version 300 es
void main() {
	vec2 corner = vec2(float(gl_VertexID & 1) * 4.0 - 1.0, float(gl_VertexID >> 1) * 4.0 - 1.0);
	gl_Position = vec4(corner, 0.0, 1.0);
}
`;

const column = (i: number) =>
	`vec3(${SRGB_TO_DISPLAY_P3.map((row) => (row[i] ?? 0).toFixed(9)).join(", ")})`;

/**
 * The encoding a colour goes through to reach a canvas: converted to Display P3
 * primaries when asked, the sRGB transfer curve applied, and premultiplied for a
 * canvas. Presents and direct draws both append it, so its names are
 * `present_`-prefixed, which a program's code never uses. Its uniforms are set
 * with `setEncoding`.
 */
export const ENCODING_GLSL = `
uniform bool present_display_p3;
uniform bool present_premultiply;

const mat3 PRESENT_SRGB_TO_P3 = mat3(${column(0)}, ${column(1)}, ${column(2)});

vec3 present_encode(vec3 c) {
	vec3 v = max(c, vec3(0.0));
	return mix(1.055 * pow(v, vec3(1.0 / 2.4)) - 0.055, v * 12.92, lessThanEqual(v, vec3(0.0031308)));
}

vec4 present_color(vec4 c) {
	vec3 rgb = c.rgb;
	if (present_display_p3) rgb = PRESENT_SRGB_TO_P3 * rgb;
	rgb = present_encode(rgb);
	float alpha = clamp(c.a, 0.0, 1.0);
	return present_premultiply ? vec4(rgb * alpha, alpha) : vec4(rgb, alpha);
}
`;

/*
 * Encodes the texture's texel for the canvas. `flip` is for the canvas, whose
 * row 0 is its bottom: texture rows run top down, as the programs drew them.
 */
const FRAGMENT_SHADER = `#version 300 es
precision highp float;
precision highp int;

uniform highp sampler2D source;
uniform bool flip;

out vec4 color;
${ENCODING_GLSL}
void main() {
	ivec2 texel = ivec2(gl_FragCoord.xy);
	if (flip) texel.y = textureSize(source, 0).y - 1 - texel.y;
	color = present_color(texelFetch(source, texel, 0));
}
`;

/** Sets the encoding's uniforms of `program`, which then keeps them: a program is used for one encoding. */
export function setEncoding(
	gl: WebGL2RenderingContext,
	program: WebGLProgram,
	{ colorSpace, premultiply }: PresentOptions,
) {
	gl.useProgram(program);
	gl.uniform1i(
		gl.getUniformLocation(program, "present_display_p3"),
		colorSpace === "display-p3" ? 1 : 0,
	);
	gl.uniform1i(gl.getUniformLocation(program, "present_premultiply"), premultiply ? 1 : 0);
	gl.useProgram(null);
}

/** Where a present draws: the canvas' default framebuffer, or a texture's. */
export type PresentTarget = {
	framebuffer: WebGLFramebuffer | null;
	width: number;
	height: number;
	flip: boolean;
};

/** Encodes linear textures for a canvas or a texture. */
export class Presenter {
	/** Issued when the backend is made, and checked at the first `encode`, by when the driver has compiled it. */
	private readonly link: Link;
	private program: WebGLProgram | undefined;
	private displayP3: WebGLUniformLocation | null = null;
	private premultiply: WebGLUniformLocation | null = null;
	private flip: WebGLUniformLocation | null = null;

	constructor(private readonly gl: WebGL2RenderingContext) {
		this.link = issueLink(gl, VERTEX_SHADER, FRAGMENT_SHADER);
	}

	/** The program, checked and set up on its first use. A failed compile throws as a link does. */
	private ready(): WebGLProgram {
		if (this.program) return this.program;
		const { gl } = this;
		const program = finishLink(gl, this.link);
		this.program = program;
		this.displayP3 = gl.getUniformLocation(program, "present_display_p3");
		this.premultiply = gl.getUniformLocation(program, "present_premultiply");
		this.flip = gl.getUniformLocation(program, "flip");
		gl.useProgram(program);
		gl.uniform1i(gl.getUniformLocation(program, "source"), 0);
		gl.useProgram(null);
		return program;
	}

	encode(source: GlTexture, target: PresentTarget, { colorSpace, premultiply }: PresentOptions) {
		const gl = this.gl;
		const program = this.ready();
		gl.bindFramebuffer(gl.FRAMEBUFFER, target.framebuffer);
		gl.viewport(0, 0, target.width, target.height);
		gl.useProgram(program);
		gl.activeTexture(gl.TEXTURE0);
		gl.bindTexture(gl.TEXTURE_2D, source.native);
		gl.bindSampler(0, null);
		gl.uniform1i(this.displayP3, colorSpace === "display-p3" ? 1 : 0);
		gl.uniform1i(this.premultiply, premultiply ? 1 : 0);
		gl.uniform1i(this.flip, target.flip ? 1 : 0);
		gl.drawArrays(gl.TRIANGLES, 0, 3);
	}

	destroy() {
		if (this.program) this.gl.deleteProgram(this.program);
		else discardLink(this.gl, this.link);
	}
}
