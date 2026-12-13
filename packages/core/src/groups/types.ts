import type { WgslType } from "../generated/WgslType";

/** The socket types a group declares, each named as the WGSL type it is. */
export const types = {
	f32: "f32",
	vec2f: "vec2f",
	vec3f: "vec3f",
	vec4f: "vec4f",
	i32: "i32",
	vec2i: "vec2i",
	vec3i: "vec3i",
	vec4i: "vec4i",
	u32: "u32",
	vec2u: "vec2u",
	vec3u: "vec3u",
	vec4u: "vec4u",
	bool: "bool",
	vec2b: "vec2b",
	vec3b: "vec3b",
	vec4b: "vec4b",
	texture: "texture",
} as const satisfies Record<WgslType, WgslType>;
