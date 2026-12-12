import { expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { buildInline } from "./build-inline";

const PLAYER = join(import.meta.dir, "..");

/**
 * Strings only mediabunny's own code holds, which survive minification: its package name and its
 * container formats. The player's calls into it (`ALL_FORMATS`, `VideoSampleSink`) are in the
 * entry, so they can't be markers.
 */
const MEDIABUNNY_MARKERS = ["mediabunny", "Matroska", "isobmff", "ftyp"];

/** A consumer subclassing the element the way a generated element module does. */
const CONSUMER = `import { type PropsSchema, ShaderElement } from "./player/js/element";

export class MyShader extends ShaderElement {
	static override readonly projectUrl = new URL("./project.bin", import.meta.url).href;
	static override readonly playerCoreUrl = new URL("./player/wasm/player-core.wasm", import.meta.url).href;
	static override readonly props: PropsSchema = { props: [] };
}
customElements.define("my-shader", MyShader);
`;

test("the inline build writes one self-contained element per renderer set and video support", async () => {
	const out = await mkdtemp(join(tmpdir(), "player-inline-"));
	try {
		const manifest = await buildInline(out);
		expect(manifest.format).toBe(2);
		expect(Object.keys(manifest.variants).sort()).toEqual([
			"both",
			"both-video",
			"webgl2",
			"webgl2-video",
			"webgpu",
			"webgpu-video",
		]);

		for (const [key, variant] of Object.entries(manifest.variants)) {
			const js = await Bun.file(join(out, variant.js)).text();
			expect(js.startsWith("/* eslint-disable */\n// @ts-nocheck\n"), key).toBe(true);
			expect(js, key).not.toContain("import(");
			expect(js, key).not.toMatch(/new URL\([^)]*wasm/);
			expect(js, key).not.toContain("player-core");
			for (const marker of MEDIABUNNY_MARKERS) {
				expect(js.includes(marker), `${key} has ${marker}`).toBe(variant.video);
			}

			const dts = await Bun.file(join(out, variant.dts)).text();
			expect(dts, key).not.toMatch(/^import |from "|require\(/m);
			expect(dts, key).toContain("export {");
		}

		for (const file of Object.values(manifest.tiers)) {
			expect(await Bun.file(join(out, file)).exists()).toBe(true);
		}

		const written = (await Bun.file(join(out, "manifest.json")).json()) as unknown;
		expect(written).toEqual(manifest);
	} finally {
		await rm(out, { recursive: true, force: true });
	}
}, 120_000);

test("each renderer set's declarations type-check a consumer under strict", async () => {
	const out = await mkdtemp(join(tmpdir(), "player-inline-types-"));
	try {
		const manifest = await buildInline(out);
		for (const variant of Object.values(manifest.variants).filter((v) => !v.video)) {
			const dir = join(out, "consumer", variant.renderers);
			await mkdir(join(dir, "player/js"), { recursive: true });
			await Bun.write(join(dir, "player/js/element.d.ts"), Bun.file(join(out, variant.dts)));
			await writeFile(join(dir, "consumer.ts"), CONSUMER);
			await writeFile(
				join(dir, "tsconfig.json"),
				JSON.stringify({
					compilerOptions: {
						strict: true,
						noEmit: true,
						module: "esnext",
						moduleResolution: "bundler",
						target: "es2022",
						lib: ["es2022", "dom", "dom.iterable"],
						types: [],
					},
					files: ["consumer.ts"],
				}),
			);
			const tsc = Bun.spawn(
				[
					process.execPath,
					join(PLAYER, "node_modules/typescript/bin/tsc"),
					"-p",
					join(dir, "tsconfig.json"),
				],
				{ stdout: "pipe", stderr: "pipe" },
			);
			const [code, stdout, stderr] = await Promise.all([
				tsc.exited,
				new Response(tsc.stdout).text(),
				new Response(tsc.stderr).text(),
			]);
			expect(stdout + stderr, variant.renderers).toBe("");
			expect(code, variant.renderers).toBe(0);
		}
	} finally {
		await rm(out, { recursive: true, force: true });
	}
}, 300_000);
