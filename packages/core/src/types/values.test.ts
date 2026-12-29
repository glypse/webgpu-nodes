import { describe, expect, it } from "bun:test";

import {
	isBuffer,
	isShared,
	isTracking,
	socketColour,
	socketKind,
	type SocketType,
	typeKind,
	valueType,
} from "./values";

describe("socket types that aren't values", () => {
	it("recognises buffers, arrays and workgroup memory by their spelling", () => {
		expect(isBuffer("buffer<vec2f>")).toBe(true);
		expect(isBuffer("array<f32, 4>")).toBe(false);
		expect(isBuffer("f32")).toBe(false);
		expect(isShared("shared")).toBe(true);
		expect(isShared("buffer<f32>")).toBe(false);
		expect(isTracking("tracking")).toBe(true);
		expect(isTracking("buffer<f32>")).toBe(false);
	});

	it("draws a buffer by its own kind, whatever its element", () => {
		expect(socketKind("buffer<i32>")).toBe("buffer");
		expect(socketKind("buffer<vec3f>")).toBe("buffer");
		expect(socketKind("array<f32, 4>")).toBe("array");
		expect(socketKind("shared")).toBe("shared");
		expect(socketKind("tracking")).toBe("tracking");
	});

	it("colours every buffer alike, and every array alike", () => {
		expect(socketColour("buffer<f32>")).toBe("buffer");
		expect(socketColour("buffer<vec4u>")).toBe("buffer");
		expect(socketColour("array<f32, 2>")).toBe("array");
		expect(socketColour("array<f32, 8>")).toBe("array");
		expect(socketColour("shared")).toBe("shared");
		expect(socketColour("tracking")).toBe("tracking");
	});

	it("takes a buffer's scalar kind from its element", () => {
		expect(typeKind("buffer<f32>")).toBe("f32");
		expect(typeKind("buffer<vec2i>")).toBe("i32");
		expect(typeKind("buffer<u32>")).toBe("u32");
		expect(typeKind("array<f32, 3>")).toBe("f32");
	});

	it("gives a buffer no value, unlike a texture", () => {
		expect(valueType("buffer<vec3f>")).toBe("buffer<vec3f>");
		expect(valueType("texture")).toBe("vec4f");
		expect(valueType("array<f32, 3>")).toBe("array<f32, 3>");
		expect(valueType("tracking")).toBe("tracking");
	});
});

// Every socket type with its own colour or shape must be told apart from the rest.
const DRAWN_APART: readonly SocketType[] = [
	"texture",
	"shared",
	"tracking",
	"array<f32, 2>",
	"buffer<f32>",
];

describe("drawn types", () => {
	it("gives texture, array, shared, tracking and buffer distinct kinds", () => {
		const kinds = DRAWN_APART.map((type) => socketKind(type));
		expect(new Set(kinds).size).toBe(DRAWN_APART.length);
	});
});
