import { afterAll, beforeAll, describe, expect, it } from "bun:test";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { initCore } from "./init";
import { GraphModel } from "./model";
import type { UniformValue } from "./plan";
import type { GraphProject } from "./wire";

await initCore();

// The emitted modules must reproduce the values the compiled frame program
// records in crates/shader-graph/tests/frame_values, for the same environments
// tests/frame_compiled.rs runs them in.

const ROOT = join(import.meta.dir, "../../../..");
const SNAPSHOTS = join(import.meta.dir, "../../crates/shader-graph/tests/frame_values");
const PLAYER_MATH = join(ROOT, "packages/player/src/math/index.ts");

const ENVIRONMENTS: readonly (readonly [pass: number, iteration: number | undefined])[] = [
	[1, undefined],
	[600, 2],
	[13, 0],
	[1, 7],
];

type Digest = { hash: string; first: number[] };
// JSON has no NaN: serde writes it as null.
type StoredDigest = { hash: string; first: (number | null)[] };
type Snapshot = { plans?: Record<string, StoredDigest[]> };

type FrameInputs = {
	time: number;
	delta: number;
	frame: number;
	canvas: readonly number[];
	passSize: readonly number[];
	iterations: Readonly<Record<string, number | undefined>>;
	textureSizes: Readonly<Record<string, readonly number[]>>;
	uniforms: Readonly<Record<string, readonly number[] | undefined>>;
};

type FrameModule = {
	frameValues: (inputs: FrameInputs) => readonly (readonly number[])[];
	frameRefs: readonly unknown[];
};

const PROJECTS: readonly { name: string; file: string }[] = [
	...["demo", "large"].map((name) => ({
		name,
		file: join(ROOT, "fixtures/perf", `${name}.json`),
	})),
	{ name: "frame-graph-maths", file: join(ROOT, "fixtures/frame-graph-maths/project.json") },
	...readdirSync(join(ROOT, "fixtures/gpu"), { withFileTypes: true })
		.filter((entry) => entry.isDirectory())
		.map((entry) => entry.name)
		.sort()
		.map((name) => ({ name, file: join(ROOT, "fixtures/gpu", name, "project.json") }))
		.filter(({ file }) => existsSync(file)),
];

const compared: string[] = [];
const graphMath: string[] = [];
let scratch = "";

beforeAll(() => {
	scratch = mkdtempSync(join(tmpdir(), "frame-typescript-"));
});

afterAll(() => {
	rmSync(scratch, { recursive: true, force: true });
	console.log(
		`frame TypeScript parity: ${String(compared.length)} programs compared, ${String(graphMath.length)} of them calling $player graph maths`,
	);
});

function isFrameModule(value: unknown): value is FrameModule {
	return (
		typeof value === "object" &&
		value !== null &&
		"frameValues" in value &&
		typeof value.frameValues === "function" &&
		"frameRefs" in value &&
		Array.isArray(value.frameRefs)
	);
}

function loadSnapshot(name: string): Snapshot {
	const file = join(SNAPSHOTS, `${name}.json`);
	if (!existsSync(file)) return {};
	return JSON.parse(readFileSync(file, "utf8")) as Snapshot;
}

function scopeSets(model: GraphModel): [label: string, scopes: string[]][] {
	return [
		["none", []],
		["editable", model.editableScopes()],
	];
}

function textureSize(id: string): readonly number[] {
	const length = new TextEncoder().encode(id).length;
	return [17 + length, 9, length % 2 === 0 ? 4 : 1];
}

function inputsAt(index: number, uniforms: Record<string, UniformValue>): FrameInputs {
	const [pass, iteration] = ENVIRONMENTS[index] ?? [1, undefined];
	return {
		time: (index * 3) / 60,
		delta: 1 / 60,
		frame: index * 3,
		canvas: [640, 360],
		passSize: [pass, Math.floor(pass / 2) + 1],
		iterations: new Proxy<Record<string, number | undefined>>({}, { get: () => iteration }),
		textureSizes: new Proxy<Record<string, readonly number[]>>(
			{},
			{ get: (_target, key) => textureSize(String(key)) },
		),
		uniforms: Object.fromEntries(
			Object.entries(uniforms).map(([name, value]) => [
				name,
				Array.isArray(value) ? [...value] : [value],
			]),
		),
	};
}

/** The xxh3-64 of the values' f32 bits, each value preceded by its length, as the Rust test hashes them. */
function digest(values: readonly (readonly number[])[]): Digest {
	let size = 0;
	for (const value of values) size += 4 + 4 * value.length;
	const buffer = new ArrayBuffer(size);
	const view = new DataView(buffer);
	let at = 0;
	for (const value of values) {
		view.setUint32(at, value.length, true);
		at += 4;
		for (const x of value) {
			view.setFloat32(at, x, true);
			at += 4;
		}
	}
	return {
		hash: xxh3_64(new Uint8Array(buffer)).toString(16).padStart(16, "0"),
		first: values.flat().slice(0, 16),
	};
}

function matches(got: Digest, want: StoredDigest | undefined): boolean {
	if (want === undefined) return false;
	return got.hash === want.hash && sameFirst(got.first, want.first);
}

function sameFirst(got: readonly number[], want: readonly (number | null)[]): boolean {
	if (got.length !== want.length) return false;
	return got.every((x, i) => Object.is(Math.fround(x), Math.fround(want[i] ?? Number.NaN)));
}

describe("frame programs emitted as TypeScript", () => {
	it("xxh3-64 of no bytes", () => {
		expect(xxh3_64(new Uint8Array()).toString(16)).toBe("2d06800538d394c2");
	});

	for (const { name, file } of PROJECTS) {
		it(
			name,
			async () => {
				const project = JSON.parse(readFileSync(file, "utf8")) as GraphProject;
				const model = new GraphModel(project, { sequentialIds: true });
				try {
					const stored = loadSnapshot(name);
					const failures: string[] = [];
					for (const [label, scopes] of scopeSets(model)) {
						const options = { uniformScopes: scopes };
						let source: string;
						try {
							source = model.frameProgramTypeScript(options);
						} catch {
							// The Rust test skips the scope sets that don't generate a plan too.
							continue;
						}
						const expected = stored.plans?.[label];
						if (!expected) {
							failures.push(
								`${label} has no snapshot: regenerate with UPDATE_FRAME_VALUES=1`,
							);
							continue;
						}
						// Graph maths (curves, ramps) come from the player's TypeScript, the same functions the export ships.
						if (source.includes('from "$player"')) graphMath.push(`${name}/${label}`);
						const wired = source.replace(
							'from "$player"',
							`from ${JSON.stringify(PLAYER_MATH)}`,
						);
						const file = join(scratch, `${name.replace(/\W/g, "_")}-${label}.ts`);
						writeFileSync(file, wired);
						const loaded: unknown = await import(pathToFileURL(file).href);
						if (!isFrameModule(loaded)) {
							failures.push(
								`${label}: the module doesn't export frameValues and frameRefs`,
							);
							continue;
						}

						const uniforms = model.planUniforms(options);
						ENVIRONMENTS.forEach((_, index) => {
							const values = loaded.frameValues(inputsAt(index, uniforms));
							if (values.length !== loaded.frameRefs.length) {
								failures.push(
									`${label} environment ${String(index)}: ${String(values.length)} values for ${String(loaded.frameRefs.length)} refs`,
								);
								return;
							}
							const got = digest(values);
							const want = expected[index];
							if (!matches(got, want)) {
								failures.push(
									`${label} environment ${String(index)}: ${got.hash} (want ${want?.hash ?? "none"})`,
								);
							}
						});
						compared.push(`${name}/${label}`);
					}
					expect(failures).toEqual([]);
				} finally {
					model.dispose();
				}
			},
			120_000,
		);
	}
});

// xxh3-64 with seed 0 and the default secret, from xxhash's specification,
// as the Rust crate `xxhash-rust` computes it.

const MASK = (1n << 64n) - 1n;
const PRIME32_1 = 0x9e3779b1n;
const PRIME32_2 = 0x85ebca77n;
const PRIME32_3 = 0xc2b2ae3dn;
const PRIME64_1 = 0x9e3779b185ebca87n;
const PRIME64_2 = 0xc2b2ae3d27d4eb4fn;
const PRIME64_3 = 0x165667b19e3779f9n;
const PRIME64_4 = 0x85ebca77c2b2ae63n;
const PRIME64_5 = 0x27d4eb2f165667c5n;
const PRIME_MX1 = 0x165667919e3779f9n;
const PRIME_MX2 = 0x9fb21c651e98df25n;
const SECRET_SIZE = 192;
const STRIPE = 64;
const STRIPES_PER_BLOCK = (SECRET_SIZE - STRIPE) / 8;
const BLOCK = STRIPE * STRIPES_PER_BLOCK;

const SECRET = new DataView(
	Uint8Array.from([
		0xb8, 0xfe, 0x6c, 0x39, 0x23, 0xa4, 0x4b, 0xbe, 0x7c, 0x01, 0x81, 0x2c, 0xf7, 0x21, 0xad,
		0x1c, 0xde, 0xd4, 0x6d, 0xe9, 0x83, 0x90, 0x97, 0xdb, 0x72, 0x40, 0xa4, 0xa4, 0xb7, 0xb3,
		0x67, 0x1f, 0xcb, 0x79, 0xe6, 0x4e, 0xcc, 0xc0, 0xe5, 0x78, 0x82, 0x5a, 0xd0, 0x7d, 0xcc,
		0xff, 0x72, 0x21, 0xb8, 0x08, 0x46, 0x74, 0xf7, 0x43, 0x24, 0x8e, 0xe0, 0x35, 0x90, 0xe6,
		0x81, 0x3a, 0x26, 0x4c, 0x3c, 0x28, 0x52, 0xbb, 0x91, 0xc3, 0x00, 0xcb, 0x88, 0xd0, 0x65,
		0x8b, 0x1b, 0x53, 0x2e, 0xa3, 0x71, 0x64, 0x48, 0x97, 0xa2, 0x0d, 0xf9, 0x4e, 0x38, 0x19,
		0xef, 0x46, 0xa9, 0xde, 0xac, 0xd8, 0xa8, 0xfa, 0x76, 0x3f, 0xe3, 0x9c, 0x34, 0x3f, 0xf9,
		0xdc, 0xbb, 0xc7, 0xc7, 0x0b, 0x4f, 0x1d, 0x8a, 0x51, 0xe0, 0x4b, 0xcd, 0xb4, 0x59, 0x31,
		0xc8, 0x9f, 0x7e, 0xc9, 0xd9, 0x78, 0x73, 0x64, 0xea, 0xc5, 0xac, 0x83, 0x34, 0xd3, 0xeb,
		0xc3, 0xc5, 0x81, 0xa0, 0xff, 0xfa, 0x13, 0x63, 0xeb, 0x17, 0x0d, 0xdd, 0x51, 0xb7, 0xf0,
		0xda, 0x49, 0xd3, 0x16, 0x55, 0x26, 0x29, 0xd4, 0x68, 0x9e, 0x2b, 0x16, 0xbe, 0x58, 0x7d,
		0x47, 0xa1, 0xfc, 0x8f, 0xf8, 0xb8, 0xd1, 0x7a, 0xd0, 0x31, 0xce, 0x45, 0xcb, 0x3a, 0x8f,
		0x95, 0x16, 0x04, 0x28, 0xaf, 0xd7, 0xfb, 0xca, 0xbb, 0x4b, 0x40, 0x7e,
	]).buffer,
);

function read64(view: DataView, at: number): bigint {
	return view.getBigUint64(at, true);
}

function read32(view: DataView, at: number): bigint {
	return BigInt(view.getUint32(at, true));
}

function mul(a: bigint, b: bigint): bigint {
	return (a * b) & MASK;
}

function rotl(x: bigint, r: bigint): bigint {
	return ((x << r) | (x >> (64n - r))) & MASK;
}

function swap64(x: bigint): bigint {
	let out = 0n;
	let rest = x;
	for (let i = 0; i < 8; i++) {
		out = (out << 8n) | (rest & 0xffn);
		rest >>= 8n;
	}
	return out;
}

/** The 128-bit product of `a` and `b`, with its halves xored. */
function fold(a: bigint, b: bigint): bigint {
	const product = a * b;
	return ((product & MASK) ^ (product >> 64n)) & MASK;
}

function avalanche64(hash: bigint): bigint {
	let h = hash ^ (hash >> 33n);
	h = mul(h, PRIME64_2);
	h ^= h >> 29n;
	h = mul(h, PRIME64_3);
	return h ^ (h >> 32n);
}

function avalanche3(hash: bigint): bigint {
	let h = hash ^ (hash >> 37n);
	h = mul(h, PRIME_MX1);
	return h ^ (h >> 32n);
}

function rrmxmx(hash: bigint, len: bigint): bigint {
	let h = hash ^ (rotl(hash, 49n) ^ rotl(hash, 24n));
	h = mul(h, PRIME_MX2);
	h ^= ((h >> 35n) + len) & MASK;
	h = mul(h, PRIME_MX2);
	return h ^ (h >> 28n);
}

function mix16(input: DataView, at: number, secret: number): bigint {
	return fold(
		read64(input, at) ^ read64(SECRET, secret),
		read64(input, at + 8) ^ read64(SECRET, secret + 8),
	);
}

function accumulate512(acc: bigint[], input: DataView, at: number, secret: number): void {
	for (let i = 0; i < 8; i++) {
		const data = read64(input, at + 8 * i);
		const key = data ^ read64(SECRET, secret + 8 * i);
		acc[i ^ 1] = ((acc[i ^ 1] ?? 0n) + data) & MASK;
		acc[i] = ((acc[i] ?? 0n) + (key & 0xffffffffn) * (key >> 32n)) & MASK;
	}
}

function scramble(acc: bigint[]): void {
	for (let i = 0; i < 8; i++) {
		let a = acc[i] ?? 0n;
		a ^= a >> 47n;
		a ^= read64(SECRET, SECRET_SIZE - STRIPE + 8 * i);
		acc[i] = mul(a, PRIME32_1);
	}
}

function xxh3_64(bytes: Uint8Array): bigint {
	const len = bytes.length;
	const n = BigInt(len);
	const input = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);

	if (len === 0) return avalanche64(read64(SECRET, 56) ^ read64(SECRET, 64));

	if (len <= 3) {
		const combined = BigInt(
			(((bytes[0] ?? 0) << 16) |
				((bytes[len >> 1] ?? 0) << 24) |
				(bytes[len - 1] ?? 0) |
				(len << 8)) >>>
				0,
		);
		return avalanche64(combined ^ (read32(SECRET, 0) ^ read32(SECRET, 4)));
	}

	if (len <= 8) {
		const first = read32(input, 0);
		const last = read32(input, len - 4);
		const bitflip = read64(SECRET, 8) ^ read64(SECRET, 16);
		return rrmxmx((last + (first << 32n)) ^ bitflip, n);
	}

	if (len <= 16) {
		const lo = read64(input, 0) ^ (read64(SECRET, 24) ^ read64(SECRET, 32));
		const hi = read64(input, len - 8) ^ (read64(SECRET, 40) ^ read64(SECRET, 48));
		return avalanche3((n + swap64(lo) + hi + fold(lo, hi)) & MASK);
	}

	if (len <= 128) {
		let acc = mul(n, PRIME64_1);
		if (len > 32) {
			if (len > 64) {
				if (len > 96) {
					acc += mix16(input, 48, 96);
					acc += mix16(input, len - 64, 112);
				}
				acc += mix16(input, 32, 64);
				acc += mix16(input, len - 48, 80);
			}
			acc += mix16(input, 16, 32);
			acc += mix16(input, len - 32, 48);
		}
		acc += mix16(input, 0, 0);
		acc += mix16(input, len - 16, 16);
		return avalanche3(acc & MASK);
	}

	if (len <= 240) {
		let acc = mul(n, PRIME64_1);
		const rounds = Math.floor(len / 16);
		for (let i = 0; i < 8; i++) acc += mix16(input, 16 * i, 16 * i);
		acc = avalanche3(acc & MASK);
		for (let i = 8; i < rounds; i++) acc += mix16(input, 16 * i, 16 * (i - 8) + 3);
		acc += mix16(input, len - 16, 136 - 17);
		return avalanche3(acc & MASK);
	}

	const acc = [
		PRIME32_3,
		PRIME64_1,
		PRIME64_2,
		PRIME64_3,
		PRIME64_4,
		PRIME32_2,
		PRIME64_5,
		PRIME32_1,
	];
	const blocks = Math.floor((len - 1) / BLOCK);
	for (let block = 0; block < blocks; block++) {
		for (let s = 0; s < STRIPES_PER_BLOCK; s++) {
			accumulate512(acc, input, block * BLOCK + s * STRIPE, s * 8);
		}
		scramble(acc);
	}
	const stripes = Math.floor((len - 1 - BLOCK * blocks) / STRIPE);
	for (let s = 0; s < stripes; s++) {
		accumulate512(acc, input, blocks * BLOCK + s * STRIPE, s * 8);
	}
	accumulate512(acc, input, len - STRIPE, SECRET_SIZE - STRIPE - 7);

	let result = mul(n, PRIME64_1);
	for (let i = 0; i < 4; i++) {
		result += fold(
			(acc[2 * i] ?? 0n) ^ read64(SECRET, 11 + 16 * i),
			(acc[2 * i + 1] ?? 0n) ^ read64(SECRET, 11 + 16 * i + 8),
		);
	}
	return avalanche3(result & MASK);
}
