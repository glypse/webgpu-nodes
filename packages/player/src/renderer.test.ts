import { describe, expect, test } from "bun:test";

import type { Backend, DirectShader, Shader } from "./backend";
import type { MediaInfo } from "./core";
import type { ExportedNode, ExportedShader } from "./exported";
import type { CompileInput, PlanInput } from "./renderer";
import { Renderer } from "./renderer";

/** A program with no textures, whose WGSL is `code`. */
function programOf(code: string): ExportedShader {
	return {
		code,
		vertexEntry: "vertex",
		fragmentEntry: "fragment",
		frame: { size: 0 },
		uniforms: { size: 0 },
		frameValues: { size: 0 },
		textures: [],
		samplers: [],
	} as unknown as ExportedShader;
}

/**
 * A backend that counts what's linked and the direct variants made. `prepare` links nothing until
 * `ready` is asked, as the real backends do; a program whose code is "broken" fails to link.
 */
function fakeBackend(options: { directable?: boolean } = {}) {
	const counts = { linked: 0, directs: 0 };
	const backend = {
		onError: () => undefined,
		maxTextureDimension: 8192,
		blockAlignment: 256,
		createBlocks: () => ({
			reserve: () => ({ size: 0, release: () => undefined }),
			destroy: () => undefined,
		}),
		emptyTexture: { width: 1, height: 1, destroy: () => undefined },
		lost: new Promise(() => undefined),
		timer: undefined,
		prepare(program: ExportedShader): Shader {
			let linked = false;
			return {
				kind: "render",
				program,
				linked: () => linked,
				ready: () => {
					if (program.code === "broken")
						return Promise.reject(new Error("the program doesn't link"));
					if (!linked) counts.linked += 1;
					linked = true;
					return Promise.resolve();
				},
			};
		},
		instantiate: () => ({
			kind: "render",
			writeUniforms: () => undefined,
			record: () => ({}),
			recordDirect: () => ({}),
			destroy: () => undefined,
		}),
		directable: () => options.directable ?? true,
		compileDirect: (shader: Shader): Promise<DirectShader> => {
			counts.directs += 1;
			if (shader.program.code === "broken")
				return Promise.reject(new Error("the variant doesn't link"));
			return Promise.resolve({ kind: "direct" });
		},
		done: () => Promise.resolve(),
		destroy: () => undefined,
	};
	return { backend: backend as unknown as Backend, counts };
}

/** A player core that takes direct drawing on, and has no assets. */
function fakeCore() {
	const core = {
		assets: [],
		direct: false,
		setDirect(on: boolean) {
			core.direct = on;
			return on;
		},
		setDrawAll: () => undefined,
		setAlias: () => undefined,
		setTargetFormat: () => undefined,
		setUniforms: () => undefined,
		destroy: () => undefined,
		fork: () => core,
	};
	return core;
}

/** A plan of render passes, on a fake core. */
function planOf(passes: ExportedNode[]) {
	const player = fakeCore();
	const input: CompileInput = {
		passes,
		resources: [],
		uniforms: {},
		player: player as unknown as PlanInput["player"],
		sources: Promise.resolve({}),
	};
	return { input, player };
}

const DIRECT = { colorSpace: "srgb" as const, premultiply: true };

describe("the direct variants kept beside the pipelines", () => {
	test("a variant leaves when the cache evicts its pipeline", async () => {
		const { backend } = fakeBackend();
		const renderer = new Renderer(backend);
		const shaderOf = (code: string) =>
			({
				kind: "render",
				program: programOf(code),
				linked: () => true,
				ready: () => Promise.resolve(),
			}) as unknown as Shader;
		const first = shaderOf("first");
		await renderer.directOf(first, DIRECT);
		expect(renderer.directNow(first, DIRECT)).toBeDefined();
		// The cache keeps 128 pipelines: 128 more after `first` evict it.
		for (let i = 0; i < 128; i++) {
			await renderer.directOf(shaderOf(`more ${String(i)}`), DIRECT);
		}
		expect(renderer.directNow(first, DIRECT)).toBeUndefined();
		expect(renderer.directNow(shaderOf("more 127"), DIRECT)).toBeDefined();
	});
});

describe("a plan compiled for direct drawing", () => {
	test("turns the core's direct drawing on, makes the last pass's variant, and links the plain pass only when a frame draws it", async () => {
		const { backend, counts } = fakeBackend();
		const renderer = new Renderer(backend);
		const { input, player } = planOf([
			{ kind: "render", program: programOf("one"), writes: ["target"] },
		]);
		const plan = await renderer.compile(input, { direct: DIRECT });
		expect(player.direct).toBe(true);
		expect(plan.direct).toBe(true);
		expect(counts.directs).toBe(1);
		expect(counts.linked).toBe(0);
	});

	test("a plan the core refuses, or with more than one pass drawing the frame, links every pass as before", async () => {
		const { backend, counts } = fakeBackend();
		const renderer = new Renderer(backend);
		const { input, player } = planOf([
			{ kind: "render", program: programOf("first"), writes: ["target"] },
			{ kind: "render", program: programOf("second"), writes: ["target"] },
		]);
		const plan = await renderer.compile(input, { direct: DIRECT });
		expect(player.direct).toBe(false);
		expect(plan.direct).toBe(false);
		expect(counts.directs).toBe(0);
		expect(counts.linked).toBe(2);
	});

	test("a plan whose program has no direct variant links every pass as before", async () => {
		const { backend, counts } = fakeBackend({ directable: false });
		const renderer = new Renderer(backend);
		const { input } = planOf([
			{ kind: "render", program: programOf("one"), writes: ["target"] },
		]);
		const plan = await renderer.compile(input, { direct: DIRECT });
		expect(plan.direct).toBe(false);
		expect(counts.linked).toBe(1);
	});

	test("a plan compiled without direct options links every pass as it compiles", async () => {
		const { backend, counts } = fakeBackend();
		const renderer = new Renderer(backend);
		const { input, player } = planOf([
			{ kind: "render", program: programOf("one"), writes: ["target"] },
		]);
		await renderer.compile(input);
		expect(player.direct).toBe(false);
		expect(counts.linked).toBe(1);
		expect(counts.directs).toBe(0);
	});

	test("a pass other than the direct one that doesn't link fails the compile, with its own error", async () => {
		const { backend } = fakeBackend();
		const renderer = new Renderer(backend);
		const { input } = planOf([
			{ kind: "render", program: programOf("broken"), writes: ["intermediate"] },
			{ kind: "render", program: programOf("one"), writes: ["target"] },
		]);
		await expect(renderer.compile(input, { direct: DIRECT })).rejects.toThrow(
			"the program doesn't link",
		);
	});

	test("the direct pass's program that doesn't link fails the compile too, with its own error", async () => {
		const { backend } = fakeBackend();
		const renderer = new Renderer(backend);
		const { input } = planOf([
			{ kind: "render", program: programOf("broken"), writes: ["target"] },
		]);
		await expect(renderer.compile(input, { direct: DIRECT })).rejects.toThrow(
			"the program doesn't link",
		);
	});
});

/**
 * A core that logs the media it is given and the tracker seconds it is asked for, in order: the
 * seconds are read from the core's durations, so the media must reach it first.
 */
function trackingCore(log: string[]) {
	return {
		assets: ["clip"],
		setDirect: () => false,
		setDrawAll: () => undefined,
		setAlias: () => undefined,
		setTargetFormat: () => undefined,
		setMediaVersion: (i: number) => log.push(`version ${String(i)}`),
		setMediaSamples: (i: number) => log.push(`samples ${String(i)}`),
		setMedia: (i: number) => log.push(`media ${String(i)}`),
		trackerSeconds: () => {
			log.push("seconds");
			return [];
		},
		destroy: () => undefined,
		fork: () => trackingCore(log),
	};
}

describe("a tracker's seconds in a renderer whose media is loaded", () => {
	const INFO: MediaInfo = { width: 4, height: 2, duration: 1 };

	/** A renderer that has the clip `INFO` long, with no samples yet. */
	function rendererWithClip(): Renderer {
		const { backend } = fakeBackend();
		const renderer = new Renderer(backend);
		renderer.media.info = () => INFO;
		renderer.media.version = () => 1;
		renderer.media.samples = () => [];
		return renderer;
	}

	const FRAME = { time: 0, delta: 0, frame: 0 };

	test("the media reaches the core before the seconds are asked for", async () => {
		const renderer = rendererWithClip();
		const log: string[] = [];
		const plan = await renderer.compile({
			passes: [{ kind: "render", program: programOf("one"), writes: ["target"] }],
			resources: [],
			uniforms: {},
			player: trackingCore(log) as unknown as PlanInput["player"],
		});
		log.length = 0;
		plan.trackerSeconds(FRAME);
		expect(log).toContain("media 0");
		expect(log.at(-1)).toBe("seconds");
	});

	test("a plan moved onto a new core sends that core its media again before the seconds", async () => {
		const renderer = rendererWithClip();
		const first: string[] = [];
		const plan = await renderer.compile({
			passes: [{ kind: "render", program: programOf("one"), writes: ["target"] }],
			resources: [],
			uniforms: {},
			player: trackingCore(first) as unknown as PlanInput["player"],
		});
		plan.trackerSeconds(FRAME);
		const second: string[] = [];
		plan.update({
			passes: [{ kind: "render", program: programOf("one"), writes: ["target"] }],
			resources: [],
			uniforms: {},
			player: trackingCore(second) as unknown as PlanInput["player"],
		});
		plan.trackerSeconds(FRAME);
		expect(second).toContain("media 0");
		expect(second.at(-1)).toBe("seconds");
	});
});
