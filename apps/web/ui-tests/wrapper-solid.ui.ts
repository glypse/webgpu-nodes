/**
 * The Solid wrapper of the root-interface export, mounted with `@solidjs/web`'s `render` in a page
 * of its own: the gain 0.5 centre pixel on each renderer, `pause()` through the wrapper's `ref`
 * handle, and the `onError` callback for an error the element raises.
 *
 * The wrapper is TSX, so the page compiles it and the app with `@solidjs/compiler`, the native
 * compiler Solid 2 is built for, through a Bun plugin. Both come from the pinned versions in
 * `packages/export-checks`, which `wrapper-page.ts` resolves the bare imports from.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { readFileSync, realpathSync } from "node:fs";
import { join } from "node:path";

import type { BunPlugin } from "bun";

import { probeWebGpu, srgb, until, untilPixel } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";
import { serveWrapperPage, type WrapperPage } from "./wrapper-page";

setDefaultTimeout(120_000);

const ROOT = join(import.meta.dir, "../../..");
const PINNED = join(ROOT, "packages/export-checks");

/** The part of `@solidjs/compiler`'s API the plugin uses, as the pinned package exports it. */
type SolidCompiler = {
	transform(
		code: string,
		options: { filename: string; generate: "dom"; dev: boolean },
	): { code: string };
};

const compiler = (await import(Bun.resolveSync("@solidjs/compiler", PINNED))) as SolidCompiler;

/**
 * The browser entry of a pinned Solid package: its `browser` condition, then its `default`, so the
 * bundle is the DOM build and not the server one that Bun's own resolution from here would pick.
 */
function browserEntry(name: string, subpath: string): string {
	const dir = join(PINNED, "node_modules", name);
	const manifest = JSON.parse(readFileSync(join(dir, "package.json"), "utf8")) as {
		exports: Record<string, unknown>;
	};
	const pick = (node: unknown): string => {
		if (typeof node === "string") return node;
		if (node && typeof node === "object") {
			const record = node as Record<string, unknown>;
			if ("browser" in record) return pick(record.browser);
			if ("default" in record) return pick(record.default);
		}
		throw new Error(`${name}${subpath} has no browser entry`);
	};
	return join(dir, pick(manifest.exports[subpath]));
}

/** Compiles `.tsx` and `.jsx` with Solid's compiler, then strips the TypeScript left in its output. */
const solidPlugin: BunPlugin = {
	name: "solid-compiler",
	setup(build) {
		build.onResolve({ filter: /^solid-js$/ }, () => ({ path: browserEntry("solid-js", ".") }));
		build.onResolve({ filter: /^@solidjs\/web$/ }, () => ({
			path: browserEntry("@solidjs/web", "."),
		}));
		// The reactive core is a dependency of `solid-js`, not a direct one of the pinned packages,
		// so it resolves from `solid-js`: the same module instance `solid-js` itself imports.
		build.onResolve({ filter: /^@solidjs\/signals$/ }, () => ({
			path: Bun.resolveSync(
				"@solidjs/signals",
				realpathSync(join(PINNED, "node_modules/solid-js")),
			),
		}));
		build.onLoad({ filter: /\.[jt]sx$/ }, async (args) => {
			const source = await Bun.file(args.path).text();
			const compiled = compiler.transform(source, {
				filename: args.path,
				generate: "dom",
				dev: true,
			});
			const code = new Bun.Transpiler({ loader: "ts" }).transformSync(compiled.code);
			return { contents: code, loader: "js" };
		});
	},
};

/**
 * The app mounts the wrapper with gain 0.5, the renderer the page asks for, and the wrapper's
 * `ref` handle and `onError` callback recorded on `window`.
 */
const page: WrapperPage = await serveWrapperPage({
	framework: "solid",
	app: {
		file: "app.tsx",
		source: (wrapper) => `import { render } from "@solidjs/web";
import RootInterface, { type RootInterfaceHandle } from "${wrapper}";

const renderer = new URLSearchParams(location.search).get("renderer") ?? "auto";
const mount = document.getElementById("app");
if (!mount) throw new Error("no #app element");
render(
	() => (
		<RootInterface
			gain={0.5}
			renderer={renderer as "auto" | "webgpu" | "webgl2"}
			ref={(handle: RootInterfaceHandle) => {
				(window as unknown as { __handle: RootInterfaceHandle }).__handle = handle;
			}}
			onError={(event) => {
				(window as unknown as { __forwarded: string[] }).__forwarded = [
					...((window as unknown as { __forwarded?: string[] }).__forwarded ?? []),
					event.detail.message,
				];
			}}
		/>
	),
	mount,
);
`,
	},
	plugins: [solidPlugin],
});
afterAll(() => page.stop());

// Decided before the suites are declared: which of them can run here.
const WEBGPU = await probeWebGpu(page.origin, "/?renderer=webgl2");

/** Waits until the element has drawn with a renderer or failed; resolves to the renderer, or undefined. */
async function settle(view: Bun.WebView): Promise<string | undefined> {
	await until(
		view,
		`document.querySelector("root-interface").drawnWith !== undefined || document.querySelector("root-interface").hasAttribute("failed")`,
		"the element to draw or fail",
	);
	return (
		(await evaluateJson<string | null>(
			view,
			`JSON.stringify(document.querySelector("root-interface").drawnWith ?? null)`,
		)) ?? undefined
	);
}

/** Opens the page for `renderer` in a view of its own, and waits for the element to settle. */
async function open(
	renderer: string,
): Promise<{ view: Bun.WebView; drawnWith: string | undefined }> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	await absorbFirstReload(view, page.origin);
	await view.navigate(`${page.origin}/?renderer=${renderer}`);
	return { view, drawnWith: await settle(view) };
}

/** The checks on a page that drew with `expected`. */
function wrapperChecks(renderer: string, expected: string) {
	describe(`the Solid wrapper drawn with ${expected} (renderer="${renderer}")`, () => {
		let view: Bun.WebView;

		beforeAll(async () => {
			const opened = await open(renderer);
			view = opened.view;
			expect(opened.drawnWith).toBe(expected);
		});

		afterAll(() => {
			view.close();
		});

		test("draws the centre pixel of gain 0.5", async () => {
			await untilPixel(view, [srgb(0.5), srgb(0.25), srgb(0.125), 255], "the wrapper's gain");
		});

		test("pause() through the ref handle stops the playback", async () => {
			expect(
				await evaluateJson<string[]>(
					view,
					`JSON.stringify(["play", "pause", "seek"].filter((name) => typeof window.__handle?.[name] === "function"))`,
				),
			).toEqual(["play", "pause", "seek"]);
			await view.evaluate(`window.__handle.pause()`);
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(document.querySelector("root-interface").playing)`,
				),
			).toBe(false);
			await view.evaluate(`window.__handle.play()`);
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(document.querySelector("root-interface").playing)`,
				),
			).toBe(true);
		});

		test("forwards the element's error event to onError", async () => {
			await view.evaluate(`document.querySelector("root-interface").dispatchEvent(
				new CustomEvent("error", { detail: { message: "forced by the test" } })
			)`);
			await until(
				view,
				`window.__forwarded?.length === 1`,
				"the onError callback to receive the forced error",
			);
			expect(
				await evaluateJson<string[]>(view, `JSON.stringify(window.__forwarded)`),
			).toEqual(["forced by the test"]);
		});
	});
}

wrapperChecks("webgl2", "webgl2");

if (WEBGPU) {
	wrapperChecks("webgpu", "webgpu");
} else {
	describe("the Solid wrapper asked for WebGPU, where there's no adapter", () => {
		test("raises an error event that onError receives", async () => {
			const { view, drawnWith } = await open("webgpu");
			try {
				expect(drawnWith).toBeUndefined();
				await until(
					view,
					`window.__forwarded?.length >= 1`,
					"onError to receive the error",
				);
			} finally {
				view.close();
			}
		});
	});
}
