import { linkProgram } from "./shader";

/** An uploaded texture, and whether it holds sRGB-encoded bytes (`SRGB8_ALPHA8`, decoded as it's sampled) rather than linear half floats. */
export type Uploaded = { texture: WebGLTexture; width: number; height: number; bytes?: boolean };

/** `SRGB8_ALPHA8`, which the GPU decodes to linear as it samples, before it filters. */
const SRGB8_ALPHA8 = 0x8c43;

/** Quarter turns folded into 0 to 3. */
function turns(quarterTurns: number): number {
	return ((Math.trunc(quarterTurns) % 4) + 4) % 4;
}

/** The size of a `width` by `height` image turned `quarterTurns` clockwise. */
export function turnedSize(
	width: number,
	height: number,
	quarterTurns: number,
): { width: number; height: number } {
	return turns(quarterTurns) % 2 === 1 ? { width: height, height: width } : { width, height };
}

/**
 * The texel of a `width` by `height` source that texel `x`, `y` of the image
 * turned `quarterTurns` clockwise shows. The decode shader uses this mapping.
 */
export function sourceTexel(
	x: number,
	y: number,
	width: number,
	height: number,
	quarterTurns: number,
): { x: number; y: number } {
	switch (turns(quarterTurns)) {
		case 1:
			return { x: y, y: height - 1 - x };
		case 2:
			return { x: width - 1 - x, y: height - 1 - y };
		case 3:
			return { x: width - 1 - y, y: x };
		default:
			return { x, y };
	}
}

// Both shaders address texels by gl_FragCoord, which counts rows up from the bottom of the
// target. The staging texture was uploaded with its image's top row at texel row 0 (no flip), and
// the target's texel row r is the same row r. Mapping texel to texel therefore keeps row 0 at the
// image top without flipping, and the triangle needs no orientation: it only has to cover the target.
const VERTEX_SHADER = `#version 300 es
void main() {
	vec2 corner = vec2(float(gl_VertexID & 1) * 4.0 - 1.0, float(gl_VertexID >> 1) * 4.0 - 1.0);
	gl_Position = vec4(corner, 0.0, 1.0);
}
`;

// Same mapping as sourceTexel, and sRGB decoding that keeps the sign for extended-range values.
const FRAGMENT_SHADER = `#version 300 es
precision highp float;
precision highp int;

uniform highp sampler2D source;
uniform int quarterTurns;
uniform int mirror;

out vec4 color;

vec3 linearFromSrgb(vec3 c) {
	vec3 a = abs(c);
	return sign(c) * mix(pow((a + 0.055) / 1.055, vec3(2.4)), a / 12.92, lessThanEqual(a, vec3(0.04045)));
}

ivec2 sourceTexel(ivec2 d, ivec2 size) {
	if (quarterTurns == 1) return ivec2(d.y, size.y - 1 - d.x);
	if (quarterTurns == 2) return size - 1 - d;
	if (quarterTurns == 3) return ivec2(size.x - 1 - d.y, d.x);
	return d;
}

void main() {
	ivec2 d = ivec2(gl_FragCoord.xy);
	ivec2 size = textureSize(source, 0);
	if (mirror == 1) d.x = ((quarterTurns & 1) == 1 ? size.y : size.x) - 1 - d.x;
	vec4 c = texelFetch(source, sourceTexel(d, size), 0);
	color = vec4(linearFromSrgb(c.rgb), c.a);
}
`;

/**
 * Uploads images as sRGB bytes, and video frames as linear, straight-alpha
 * rgba16float textures. A video frame goes into an rgba8 staging texture
 * unchanged (sRGB encoded), then a pass decodes it and turns it clockwise by
 * quarter turns.
 * Sets the unpack state it needs before each upload.
 */
export class MediaUploader {
	private readonly program: WebGLProgram;
	private readonly vertexArray: WebGLVertexArrayObject;
	private readonly framebuffer: WebGLFramebuffer;
	private readonly sourceUniform: WebGLUniformLocation | null;
	private readonly turnsUniform: WebGLUniformLocation | null;
	private readonly mirrorUniform: WebGLUniformLocation | null;
	/**
	 * The staging texture video frames are uploaded into, kept while its size
	 * holds. It's mutable, so texImage2D can fill it for any frame format.
	 */
	private videoStaging: { texture: WebGLTexture; width: number; height: number } | undefined;

	constructor(private readonly gl: WebGL2RenderingContext) {
		// The output is a float render target, which needs this extension.
		if (!gl.getExtension("EXT_color_buffer_float")) {
			throw new Error("WebGL2 needs EXT_color_buffer_float to decode media.");
		}
		this.program = linkProgram(gl, VERTEX_SHADER, FRAGMENT_SHADER);
		this.sourceUniform = gl.getUniformLocation(this.program, "source");
		this.turnsUniform = gl.getUniformLocation(this.program, "quarterTurns");
		this.mirrorUniform = gl.getUniformLocation(this.program, "mirror");
		this.vertexArray = gl.createVertexArray();
		this.framebuffer = gl.createFramebuffer();
	}

	/**
	 * A texture of an image, sRGB-encoded and straight-alpha as it is. Every still is 8 bits a
	 * channel by here, so it goes into an `SRGB8_ALPHA8` texture as bytes, which sampling reads as linear.
	 */
	image(bitmap: ImageBitmap): Uploaded {
		const { width, height } = bitmap;
		const staging = this.stagingTexture(width, height, SRGB8_ALPHA8);
		this.unpackAsIs();
		this.gl.texSubImage2D(
			this.gl.TEXTURE_2D,
			0,
			0,
			0,
			this.gl.RGBA,
			this.gl.UNSIGNED_BYTE,
			bitmap,
		);
		return { texture: staging, width, height, bytes: true };
	}

	/**
	 * A linear texture of a video frame turned `quarterTurns` clockwise, then flipped horizontally
	 * when `mirror` is set, reusing `target` when it's the right size. Every frame format goes through
	 * texImage2D: its chroma conversion is the one WebGPU's picture has.
	 */
	videoFrame(
		frame: VideoFrame,
		quarterTurns: number,
		target?: Uploaded,
		mirror = false,
	): Uploaded {
		const { gl } = this;
		const width = frame.displayWidth;
		const height = frame.displayHeight;
		const staging = this.videoStagingTexture(width, height);
		this.unpackAsIs();
		gl.bindTexture(gl.TEXTURE_2D, staging);
		gl.texImage2D(
			gl.TEXTURE_2D,
			0,
			gl.RGBA8,
			width,
			height,
			0,
			gl.RGBA,
			gl.UNSIGNED_BYTE,
			frame,
		);
		return this.decode(staging, width, height, quarterTurns, target, mirror);
	}

	/** Sets the unpack state an upload needs: pixels as they are, no flip, no premultiply, no colour conversion. */
	private unpackAsIs() {
		const gl = this.gl;
		gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
		gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
		gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE);
	}

	/**
	 * Draws the staging texture, `width` by `height` before turning, into the
	 * output: `target` when it's the right size. The staging texture is left
	 * for the caller to free or keep.
	 */
	private decode(
		staging: WebGLTexture,
		width: number,
		height: number,
		quarterTurns: number,
		target?: Uploaded,
		mirror = false,
	): Uploaded {
		const gl = this.gl;
		const turned = turns(quarterTurns);
		const size = turnedSize(width, height, turned);

		let output: Uploaded;
		if (target?.width === size.width && target.height === size.height) {
			output = target;
		} else {
			if (target) gl.deleteTexture(target.texture);
			const texture = gl.createTexture();
			gl.bindTexture(gl.TEXTURE_2D, texture);
			gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA16F, size.width, size.height);
			output = { texture, width: size.width, height: size.height };
		}

		gl.bindFramebuffer(gl.FRAMEBUFFER, this.framebuffer);
		gl.framebufferTexture2D(
			gl.FRAMEBUFFER,
			gl.COLOR_ATTACHMENT0,
			gl.TEXTURE_2D,
			output.texture,
			0,
		);
		gl.viewport(0, 0, size.width, size.height);
		gl.useProgram(this.program);
		gl.bindVertexArray(this.vertexArray);
		gl.activeTexture(gl.TEXTURE0);
		gl.bindTexture(gl.TEXTURE_2D, staging);
		gl.uniform1i(this.sourceUniform, 0);
		gl.uniform1i(this.turnsUniform, turned);
		gl.uniform1i(this.mirrorUniform, mirror ? 1 : 0);
		gl.drawArrays(gl.TRIANGLES, 0, 3);
		gl.bindFramebuffer(gl.FRAMEBUFFER, null);
		return output;
	}

	/** An immutable texture of `width` by `height` for an image to be uploaded into: deleted after decoding, or kept when it holds the image as it is. */
	private stagingTexture(width: number, height: number, internalFormat: number): WebGLTexture {
		const gl = this.gl;
		const texture = gl.createTexture();
		gl.bindTexture(gl.TEXTURE_2D, texture);
		gl.texStorage2D(gl.TEXTURE_2D, 1, internalFormat, width, height);
		return texture;
	}

	/** The video staging texture, made again only when its size changes. */
	private videoStagingTexture(width: number, height: number): WebGLTexture {
		const kept = this.videoStaging;
		if (kept?.width === width && kept.height === height) return kept.texture;
		const gl = this.gl;
		if (kept) gl.deleteTexture(kept.texture);
		// One level, so it's complete under any sampler: the renderer leaves a mipmapped sampler
		// bound to this unit, and an incomplete texture reads as black through it.
		const texture = gl.createTexture();
		gl.bindTexture(gl.TEXTURE_2D, texture);
		gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAX_LEVEL, 0);
		this.videoStaging = { texture, width, height };
		return texture;
	}

	destroy(): void {
		if (this.videoStaging) this.gl.deleteTexture(this.videoStaging.texture);
		this.videoStaging = undefined;
		this.gl.deleteProgram(this.program);
		this.gl.deleteVertexArray(this.vertexArray);
		this.gl.deleteFramebuffer(this.framebuffer);
	}
}
