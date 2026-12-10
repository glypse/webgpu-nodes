import { expect, it } from "bun:test";
import { readFileSync } from "node:fs";

import type { ColorSpace, CurvePoint } from "$core";

import * as math from "./index";

// The Rust cases in `fixtures/graph-math/cases.json`, written by `cargo test -p graph-math`.
const FIXTURE = new URL("../../../../fixtures/graph-math/cases.json", import.meta.url);

const SPECIAL = new Map<string, number>([
	["NaN", Number.NaN],
	["Infinity", Number.POSITIVE_INFINITY],
	["-Infinity", Number.NEGATIVE_INFINITY],
	["-0", -0],
]);

function decode(value: unknown): unknown {
	if (typeof value === "string") return SPECIAL.get(value) ?? value;
	if (Array.isArray(value)) return value.map(decode);
	if (value && typeof value === "object") {
		return Object.fromEntries(Object.entries(value).map(([key, v]) => [key, decode(v)]));
	}
	return value;
}

function same(actual: unknown, expected: unknown): boolean {
	if (typeof expected === "number") return Object.is(actual, expected);
	if (Array.isArray(expected)) {
		return (
			Array.isArray(actual) &&
			actual.length === expected.length &&
			expected.every((item, i) => same(actual[i], item))
		);
	}
	if (expected && typeof expected === "object") {
		const keys = Object.keys(expected);
		return (
			!!actual &&
			typeof actual === "object" &&
			Object.keys(actual).length === keys.length &&
			keys.every((key) =>
				same(
					(actual as Record<string, unknown>)[key],
					(expected as Record<string, unknown>)[key],
				),
			)
		);
	}
	return actual === expected;
}

type Args = unknown[];

const calls: Record<string, (args: Args) => unknown> = {
	evaluateCurve: (a) => math.evaluateCurve(a[0] as CurvePoint[], a[1] as number),
	curveSegments: (a) => math.curveSegments(a[0] as CurvePoint[]),
	segmentParameter: (a) => math.segmentParameter(a[0] as math.CurveSegment, a[1] as number),
	segmentPoint: (a) => math.segmentPoint(a[0] as math.CurveSegment, a[1] as number),
	evaluateRamp: (a) =>
		math.evaluateRamp(a[0] as math.RampColorStop[], a[1] as number, a[2] as math.RampModes),
	evaluateConverted: (a) =>
		math.evaluateConverted(
			a[0] as math.RampColorStop[],
			a[1] as number,
			a[2] as math.RampModes,
		),
	convertStops: (a) => math.convertStops(a[0] as math.RampColorStop[], a[1] as math.RampModes),
	rampToSpace: (a) => math.rampToSpace(a[0] as math.Vec4, a[1] as number),
	rampFromSpace: (a) => math.rampFromSpace(a[0] as math.Vec4, a[1] as number),
	hueDelta: (a) => math.hueDelta(a[0] as number, a[1] as number, a[2] as number),
	srgbEncode: (a) => math.srgbEncode(a[0] as number),
	srgbDecode: (a) => math.srgbDecode(a[0] as number),
	encodeRgb: (a) => math.encodeRgb(a[0] as math.Rgb),
	decodeRgb: (a) => math.decodeRgb(a[0] as math.Rgb),
	encodeIn: (a) => math.encodeIn(a[0] as math.Rgb, a[1] as ColorSpace),
	decodeFrom: (a) => math.decodeFrom(a[0] as math.Rgb, a[1] as ColorSpace),
	toGamut: (a) => math.toGamut(a[0] as math.Rgb, a[1] as ColorSpace),
	fromGamut: (a) => math.fromGamut(a[0] as math.Rgb, a[1] as ColorSpace),
	clipToGamut: (a) => math.clipToGamut(a[0] as math.Rgb, a[1] as ColorSpace),
	inGamut: (a) => math.inGamut(a[0] as math.Rgb, a[1] as ColorSpace),
	rgbToHsv: (a) => math.rgbToHsv(a[0] as math.Rgb),
	hsvToRgb: (a) => math.hsvToRgb(a[0] as math.Hsv),
	linearToOklch: (a) => math.linearToOklch(a[0] as math.Rgb),
	oklchToLinearUnmapped: (a) => math.oklchToLinearUnmapped(a[0] as math.Lch),
	oklchToLinear: (a) => math.oklchToLinear(a[0] as math.Lch, a[1] as ColorSpace),
	colorToLinear: (a) => math.colorToLinear(a[0] as math.ColorMode, a[1] as math.ColorComponents),
	linearToColor: (a) =>
		math.linearToColor(a[0] as math.ColorMode, a[1] as math.Rgb, a[2] as number),
	convertColorMode: (a) =>
		math.convertColorMode(
			a[0] as math.ColorMode,
			a[1] as math.ColorMode,
			a[2] as math.ColorComponents,
		),
};

type Case = { function: string; input: unknown[]; output: unknown };

it("matches the Rust graph-math on every fixture case, bit for bit", () => {
	const fixture = JSON.parse(readFileSync(FIXTURE, "utf8")) as { cases: Case[] };
	const failures: string[] = [];
	const seen = new Set<string>();
	fixture.cases.forEach((c, i) => {
		seen.add(c.function);
		const call = calls[c.function];
		if (!call) {
			failures.push(`${String(i)}: no TypeScript function for ${c.function}`);
			return;
		}
		const actual = call(decode(c.input) as Args);
		if (!same(actual, decode(c.output))) {
			failures.push(
				`${String(i)} ${c.function}(${JSON.stringify(c.input)}): ${JSON.stringify(actual)} != ${JSON.stringify(c.output)}`,
			);
		}
	});
	expect({ count: failures.length, first: failures.slice(0, 10) }).toEqual({
		count: 0,
		first: [],
	});
	expect([...seen].sort()).toEqual(Object.keys(calls).sort());
});

it("returns the last point's y at the last x, which no segment reaches", () => {
	const point = (x: number, y: number): CurvePoint => ({
		x,
		y,
		kind: "vector",
		left: { x: 0, y: 0 },
		right: { x: 0, y: 0 },
	});
	expect(math.evaluateCurve([point(0, 0), point(1, 0.25)], 1)).toBe(0.25);
});
