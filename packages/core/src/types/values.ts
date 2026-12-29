// Value types as the editor names them: a WGSL type, a texture, an array or a buffer.
// The core decides every type; these helpers only read a type's spelling.

import type { WgslType as WireSocketType } from "../generated/WgslType";

export type SocketType = WireSocketType;

/** An array socket's type, `array<f32, N>`: a fixed-length array of f32. */
type ArrayType = Extract<SocketType, `array<${string}>`>;

/** A buffer socket's type, `buffer<ELEMENT>`: a GPU buffer of one element type. */
export type BufferType = Extract<SocketType, `buffer<${string}>`>;

/** A WGSL value type: every socket type but the texture, workgroup memory, tracking, arrays and buffers. */
export type WgslType = Exclude<
	SocketType,
	"texture" | "shared" | "tracking" | ArrayType | BufferType
>;

function isArrayType(type: SocketType): type is ArrayType {
	return type.startsWith("array<");
}

export function isBuffer(type: unknown): type is BufferType {
	return typeof type === "string" && type.startsWith("buffer<");
}

/**
 * A Texture socket's type. A texture isn't a WGSL value: every Texture
 * socket resolves while compiling to one image.
 */
const TEXTURE = "texture";

export function isTexture(type: unknown): type is typeof TEXTURE {
	return type === TEXTURE;
}

/** Workgroup memory, which a Workgroup Share gives and a Workgroup Read takes. It has no value. */
const SHARED = "shared";

export function isShared(type: unknown): type is typeof SHARED {
	return type === SHARED;
}

/** A body tracker's points, which a Body Tracking gives and the nodes reading points take. It has no value. */
const TRACKING = "tracking";

export function isTracking(type: unknown): type is typeof TRACKING {
	return type === TRACKING;
}

/**
 * The value a socket gives a value input: a texture's colour at the pixel. A
 * buffer or tracking has no value, so it stays as it is.
 */
export function valueType(
	type: Exclude<SocketType, "shared">,
): WgslType | ArrayType | BufferType | typeof TRACKING {
	return type === TEXTURE ? "vec4f" : type;
}

/** The name of a socket's colour in the theme: an array's or a buffer's is one for every length or element. */
export function socketColour(type: SocketType): string {
	if (isBuffer(type)) return "buffer";
	return isArrayType(type) ? "array" : type;
}

export const SCALAR_KINDS = ["bool", "u32", "i32", "f32"] as const;
export type ScalarKind = (typeof SCALAR_KINDS)[number];

/** The kind a socket is drawn by: its scalar kind, or a texture's, workgroup memory's, tracking's, an array's or a buffer's own. */
export function socketKind(
	type: SocketType,
): ScalarKind | typeof TEXTURE | typeof SHARED | typeof TRACKING | "array" | "buffer" {
	if (type === TEXTURE) return TEXTURE;
	if (type === SHARED) return SHARED;
	if (type === TRACKING) return TRACKING;
	if (isBuffer(type)) return "buffer";
	return isArrayType(type) ? "array" : typeKind(type);
}

/** An array's kind is its elements', which are f32; a buffer's is its element's. */
export function typeKind(type: SocketType): ScalarKind {
	if (isArrayType(type)) return "f32";
	const value = isBuffer(type) ? type.slice("buffer<".length) : type;
	const letter = value.startsWith("vec") ? value[4] : value[0];
	switch (letter) {
		case "i":
			return "i32";
		case "u":
			return "u32";
		case "b":
			return "bool";
		default:
			return "f32";
	}
}

export function typeComponents(type: SocketType): 1 | 2 | 3 | 4 {
	return !isArrayType(type) && type.startsWith("vec") ? (Number(type[3]) as 2 | 3 | 4) : 1;
}

/** Named sets of types, e.g. for what a group's type variable may take. */
export const TYPE_SETS: readonly { id: string; label: string; types: readonly SocketType[] }[] = [
	{ id: "float", label: "Float", types: ["f32", "vec2f", "vec3f", "vec4f"] },
	{ id: "int", label: "Integer", types: ["i32", "vec2i", "vec3i", "vec4i"] },
	{ id: "uint", label: "Unsigned", types: ["u32", "vec2u", "vec3u", "vec4u"] },
	{ id: "bool", label: "Boolean", types: ["bool", "vec2b", "vec3b", "vec4b"] },
	{
		id: "signed",
		label: "Signed number",
		types: ["f32", "vec2f", "vec3f", "vec4f", "i32", "vec2i", "vec3i", "vec4i"],
	},
	{
		id: "number",
		label: "Any number",
		types: [
			"f32",
			"vec2f",
			"vec3f",
			"vec4f",
			"i32",
			"vec2i",
			"vec3i",
			"vec4i",
			"u32",
			"vec2u",
			"vec3u",
			"vec4u",
		],
	},
	{
		id: "any",
		label: "Any",
		types: [
			"f32",
			"vec2f",
			"vec3f",
			"vec4f",
			"i32",
			"vec2i",
			"vec3i",
			"vec4i",
			"u32",
			"vec2u",
			"vec3u",
			"vec4u",
			"bool",
			"vec2b",
			"vec3b",
			"vec4b",
		],
	},
];

/** The named set `types` make up, in whatever order. */
export function typeSetOf(types: readonly SocketType[]) {
	return TYPE_SETS.find(
		(set) => set.types.length === types.length && set.types.every((t) => types.includes(t)),
	);
}

/** `types` with `type`, when among them, first: the one taken when nothing decides. */
export function withDefaultType(
	types: readonly SocketType[],
	type: SocketType | undefined,
): readonly SocketType[] {
	return type !== undefined && types.includes(type)
		? [type, ...types.filter((t) => t !== type)]
		: types;
}
