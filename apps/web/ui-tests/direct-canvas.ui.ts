/**
 * An export's last pass drawn straight into its canvas, against the old path on the same page and
 * renderer. Each fixture is exported as its element would export it, and read back both ways.
 * The direct picture must match the old one to one step of 255 per channel at most, and the direct
 * path must really have run (its `drawSurface` count), which the old path's must not.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";

import { refuseTracking } from "./export-element";
import { probeWebGpu } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";

setDefaultTimeout(120_000);

const ROOT = join(import.meta.dir, "../../..");
const WASM = join(ROOT, "packages/core/player-wasm/player-core.wasm");

/**
 * Fixtures without assets, for the paths the direct variant is built for: a plain colour, alpha, values
 * outside 0 to 1, a Display P3 canvas, a last pass that samples textures (many passes), and one that
 * reads the pixel's position.
 */
const FIXTURES = [
	"feature-output-vec4f-alpha",
	"blend-normal-out-of-range",
	"feature-color-space-display-p3",
	"blur-variable-uniform",
	"smoke-uv",
	"feature-resolution-64x64",
];

/** Each fixture's `project.bin`, as its export writes it. */
async function exportsOf(names: readonly string[]): Promise<Map<string, Uint8Array>> {
	const exports = new Map<string, Uint8Array>();
	for (const name of names) {
		const project = JSON.parse(
			await Bun.file(join(ROOT, "fixtures/gpu", name, "project.json")).text(),
		) as GraphProject;
		const model = new GraphModel(project);
		const exported = await model.exportProject({
			tag: "direct-canvas",
			renderers: ["webgpu", "webgl2"],
			language: "typescript",
			mode: "npm",
			framework: null,
		});
		refuseTracking(exported);
		model.dispose();
		const file = exported.files.find((f) => f.path === "project.bin");
		if (!file || typeof file.contents === "string")
			throw new Error(`${name} has no project.bin`);
		exports.set(name, new Uint8Array(file.contents));
	}
	return exports;
}

const PAGE = await Bun.build({
	entrypoints: [join(import.meta.dir, "direct-canvas-page.ts")],
	target: "browser",
	format: "esm",
	// The page's `$player` is the sources, not the package's build.
	conditions: ["webgpu-nodes-source"],
});
const [script] = PAGE.outputs;
if (!PAGE.success || !script) {
	throw new Error(`bundling the page failed: ${PAGE.logs.map((log) => log.message).join("\n")}`);
}
const pageScript = await script.text();
const projects = await exportsOf(FIXTURES);
const wasm = await Bun.file(WASM).bytes();

const server = Bun.serve({
	port: 0,
	fetch(request) {
		const url = new URL(request.url);
		if (url.pathname === "/direct.js") {
			return new Response(pageScript, { headers: { "content-type": "text/javascript" } });
		}
		if (url.pathname === "/player-core.wasm") {
			return new Response(wasm, { headers: { "content-type": "application/wasm" } });
		}
		const bin = projects.get(url.pathname.slice(1).replace(/\.bin$/, ""));
		if (url.pathname.endsWith(".bin") && bin) {
			return new Response(new Uint8Array(bin), {
				headers: { "content-type": "application/octet-stream" },
			});
		}
		return new Response(
			`<!doctype html><meta charset="utf-8"><script type="module" src="/direct.js"></script>`,
			{ headers: { "content-type": "text/html" } },
		);
	},
});
const origin = server.url.origin;
afterAll(() => server.stop(true));

const WEBGPU = await probeWebGpu(origin, "/");

type Compared = {
	project: string;
	able: boolean;
	oldDraws: number;
	directDraws: number;
	max: number;
	differ: number;
	nonzero: number;
	of: number;
};

for (const renderer of ["webgpu", "webgl2"] as const) {
	describe.skipIf(renderer === "webgpu" && !WEBGPU)(`the direct canvas on ${renderer}`, () => {
		let view: Bun.WebView;

		/** Runs a page function that resolves to a `Compared`, and fails the test on a page error. */
		async function run(call: string): Promise<Compared> {
			const result = await evaluateJson<Compared | { error: string }>(
				view,
				`new Promise(async (resolve) => { try { resolve(JSON.stringify(await ${call})); } catch (e) { resolve(JSON.stringify({ error: String((e && e.stack) || e) })); } })`,
			);
			if ("error" in result) throw new Error(result.error);
			return result;
		}

		beforeAll(async () => {
			view = new Bun.WebView({
				width: 800,
				height: 600,
				backend: await chromeBackend(),
				console: (type, ...args) => {
					if (type === "error") console.error(...args.map(String));
				},
			});
			await absorbFirstReload(view, origin);
			await view.navigate(`${origin}/?renderer=${renderer}`);
		});

		afterAll(() => {
			view.close();
		});

		for (const project of FIXTURES) {
			test(`${project} draws the same directly, within one step`, async () => {
				const result = await run(`window.compare(${JSON.stringify(project)})`);
				expect(result.able).toBe(true);
				expect(result.oldDraws).toBe(0);
				expect(result.directDraws).toBeGreaterThan(0);
				expect(result.nonzero).toBeGreaterThan(0);
				expect(result.max).toBeLessThanOrEqual(1);
			});
		}

		test("a resize draws the new size directly, within one step", async () => {
			const sizes = [
				{ width: 96, height: 64 },
				{ width: 64, height: 48 },
			];
			const result = await run(
				`window.compare(${JSON.stringify("blur-variable-uniform")}, ${JSON.stringify(sizes)})`,
			);
			expect(result.directDraws).toBeGreaterThanOrEqual(2);
			expect(result.oldDraws).toBe(0);
			expect(result.max).toBeLessThanOrEqual(1);
		});

		test("a canvas in another colour space than its variant was compiled for gets its own variant, within one step", async () => {
			const result = await run(
				`window.compare(${JSON.stringify("feature-color-space-display-p3")}, [{ width: 96, height: 64 }], { compiled: "srgb", target: "display-p3" })`,
			);
			expect(result.directDraws).toBeGreaterThan(0);
			expect(result.oldDraws).toBe(0);
			expect(result.max).toBeLessThanOrEqual(1);
		});

		test("a program that doesn't compile raises the same error with a direct variant as without", async () => {
			const result = await evaluateJson<{
				plain: { name: string; message: string; code: string };
				direct: { name: string; message: string; code: string };
			}>(
				view,
				`new Promise(async (resolve) => { try { resolve(JSON.stringify(await window.broken(${JSON.stringify("smoke-uv")}))); } catch (e) { resolve(JSON.stringify({ plain: { name: "error", message: String(e), code: "" }, direct: { name: "error", message: "", code: "" } })); } })`,
			);
			expect(result.plain.name).toBe("ProgramError");
			expect(result.direct).toEqual(result.plain);
		});

		test("a direct frame then a readback draws the target and reads it back, within one step", async () => {
			const result = await run(`window.readback(${JSON.stringify("smoke-uv")})`);
			expect(result.able).toBe(true);
			expect(result.directDraws).toBe(1);
			expect(result.max).toBeLessThanOrEqual(1);
		});
	});
}
