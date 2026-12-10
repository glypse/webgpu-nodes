import type { TextureFormat } from "$core";

/*
 * WebGL2 enums as numbers, so the table loads outside a browser (the tests run
 * under Bun).
 */
const GL = {
	RED: 0x1903,
	RG: 0x8227,
	RGBA: 0x1908,
	RED_INTEGER: 0x8d94,
	RG_INTEGER: 0x8228,
	RGBA_INTEGER: 0x8d99,
	R16F: 0x822d,
	RG16F: 0x822f,
	RGBA16F: 0x881a,
	R32F: 0x822e,
	RG32F: 0x8230,
	RGBA32F: 0x8814,
	RGBA8: 0x8058,
	R32I: 0x8235,
	RG32I: 0x823b,
	RGBA32I: 0x8d82,
	R32UI: 0x8236,
	RG32UI: 0x823c,
	RGBA32UI: 0x8d70,
	FLOAT: 0x1406,
	HALF_FLOAT: 0x140b,
	UNSIGNED_BYTE: 0x1401,
	INT: 0x1404,
	UNSIGNED_INT: 0x1405,
} as const;

/** How a format's channels are read and written in shaders. */
export type Scalar = "float" | "sint" | "uint";

export type GlFormat = {
	internalFormat: number;
	format: number;
	type: number;
	scalar: Scalar;
};

/** The WebGL2 texture format of each `TextureFormat`, as texStorage2D and texImage2D take them. */
export const GL_FORMATS: Record<TextureFormat, GlFormat> = {
	rgba16float: {
		internalFormat: GL.RGBA16F,
		format: GL.RGBA,
		type: GL.HALF_FLOAT,
		scalar: "float",
	},
	rg16float: { internalFormat: GL.RG16F, format: GL.RG, type: GL.HALF_FLOAT, scalar: "float" },
	r16float: { internalFormat: GL.R16F, format: GL.RED, type: GL.HALF_FLOAT, scalar: "float" },
	rgba32float: { internalFormat: GL.RGBA32F, format: GL.RGBA, type: GL.FLOAT, scalar: "float" },
	rg32float: { internalFormat: GL.RG32F, format: GL.RG, type: GL.FLOAT, scalar: "float" },
	r32float: { internalFormat: GL.R32F, format: GL.RED, type: GL.FLOAT, scalar: "float" },
	rgba8unorm: {
		internalFormat: GL.RGBA8,
		format: GL.RGBA,
		type: GL.UNSIGNED_BYTE,
		scalar: "float",
	},
	rgba32uint: {
		internalFormat: GL.RGBA32UI,
		format: GL.RGBA_INTEGER,
		type: GL.UNSIGNED_INT,
		scalar: "uint",
	},
	rg32uint: {
		internalFormat: GL.RG32UI,
		format: GL.RG_INTEGER,
		type: GL.UNSIGNED_INT,
		scalar: "uint",
	},
	r32uint: {
		internalFormat: GL.R32UI,
		format: GL.RED_INTEGER,
		type: GL.UNSIGNED_INT,
		scalar: "uint",
	},
	rgba32sint: {
		internalFormat: GL.RGBA32I,
		format: GL.RGBA_INTEGER,
		type: GL.INT,
		scalar: "sint",
	},
	rg32sint: { internalFormat: GL.RG32I, format: GL.RG_INTEGER, type: GL.INT, scalar: "sint" },
	r32sint: { internalFormat: GL.R32I, format: GL.RED_INTEGER, type: GL.INT, scalar: "sint" },
};
