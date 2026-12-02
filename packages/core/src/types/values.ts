// Value types as the editor names them: a WGSL type, or a texture. The core
// decides every type; these helpers only read a type's spelling.

import type { WgslType as WireSocketType } from "../generated/WgslType";

export type SocketType = WireSocketType;

/** A WGSL value type: every socket type but the texture. */
export type WgslType = Exclude<SocketType, "texture">;

/**
 * A Texture socket's type. A texture isn't a WGSL value: every Texture
 * socket resolves while compiling to one image.
 */
export const TEXTURE = "texture";

export function isTexture(type: unknown): type is typeof TEXTURE {
	return type === TEXTURE;
}

/** The value a socket gives a value input: a texture's colour at the pixel. */
export function valueType(type: SocketType): WgslType {
	return type === TEXTURE ? "vec4f" : type;
}

export const SCALAR_KINDS = ["bool", "u32", "i32", "f32"] as const;
export type ScalarKind = (typeof SCALAR_KINDS)[number];

/** The kind a socket is drawn by: its scalar kind, or a texture's own. */
export function socketKind(type: SocketType): ScalarKind | typeof TEXTURE {
	return type === TEXTURE ? TEXTURE : typeKind(type);
}

export function typeKind(type: WgslType): ScalarKind {
	const letter = type.startsWith("vec") ? type[4] : type[0];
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

export function typeComponents(type: WgslType): 1 | 2 | 3 | 4 {
	return type.startsWith("vec") ? (Number(type[3]) as 2 | 3 | 4) : 1;
}

/** The spelling of a type in WGSL source. Bool vectors have no predeclared alias. */
export function wgslTypeName(type: WgslType): string {
	if (typeKind(type) === "bool" && typeComponents(type) > 1) {
		return `vec${String(typeComponents(type))}<bool>`;
	}
	return type;
}

/** Named sets of types, e.g. for what a group's type variable may take. */
export const TYPE_SETS: readonly { id: string; label: string; types: readonly WgslType[] }[] = [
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
export function typeSetOf(types: readonly WgslType[]) {
	return TYPE_SETS.find(
		(set) => set.types.length === types.length && set.types.every((t) => types.includes(t)),
	);
}

/** `types` with `type`, when among them, first: the one taken when nothing decides. */
export function withDefaultType(
	types: readonly WgslType[],
	type: WgslType | undefined,
): readonly WgslType[] {
	return type !== undefined && types.includes(type)
		? [type, ...types.filter((t) => t !== type)]
		: types;
}
