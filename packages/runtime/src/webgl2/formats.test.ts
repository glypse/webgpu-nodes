import { describe, expect, it } from "bun:test";

import { GL_FORMATS } from "./formats";

const RED = 0x1903;
const RG = 0x8227;
const RGBA = 0x1908;
const RED_INTEGER = 0x8d94;
const RG_INTEGER = 0x8228;
const RGBA_INTEGER = 0x8d99;
const FLOAT = 0x1406;
const HALF_FLOAT = 0x140b;
const UNSIGNED_BYTE = 0x1401;
const INT = 0x1404;
const UNSIGNED_INT = 0x1405;

describe("GL_FORMATS", () => {
	it("pairs each format's channels with the matching base format", () => {
		for (const [name, { format }] of Object.entries(GL_FORMATS)) {
			const integer = /(sint|uint)$/.test(name);
			const expected = name.startsWith("rgba")
				? integer
					? RGBA_INTEGER
					: RGBA
				: name.startsWith("rg")
					? integer
						? RG_INTEGER
						: RG
					: integer
						? RED_INTEGER
						: RED;
			expect([name, format]).toEqual([name, expected]);
		}
	});

	it("reads integer formats as integers and float formats as floats", () => {
		for (const [name, { scalar, type }] of Object.entries(GL_FORMATS)) {
			if (name.endsWith("sint")) expect([name, type]).toEqual([name, INT]);
			else if (name.endsWith("uint")) expect([name, type]).toEqual([name, UNSIGNED_INT]);
			else expect(scalar).toBe("float");
			if (name.endsWith("float")) {
				expect([name, type === FLOAT || type === HALF_FLOAT]).toEqual([name, true]);
			}
		}
	});

	it("gives integer formats the scalar their name says", () => {
		expect(GL_FORMATS.rgba32sint.scalar).toBe("sint");
		expect(GL_FORMATS.r32uint.scalar).toBe("uint");
		expect(GL_FORMATS.rgba8unorm).toMatchObject({ scalar: "float", type: UNSIGNED_BYTE });
	});
});
