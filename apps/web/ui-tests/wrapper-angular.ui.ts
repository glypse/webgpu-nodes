/**
 * The Angular wrapper of the root-interface export, in a zoneless Angular 22 app: the app is
 * compiled ahead of time with ngtsc (the wrapper and the app, which both have decorators), the
 * rest is bundled as is. The app hosts the wrapper with gain 0.5, and the page reads the centre
 * pixel on each renderer the way `element.ui.ts` does. Calling `pause()` through the wrapper's
 * component works, and so does its `error` output, which the test drives with the element's own
 * `error` event.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { readdir, readFile } from "node:fs/promises";
import { basename, dirname, join } from "node:path";

import { compileAngular, type SourceFile } from "$export-checks";
import type { BunPlugin } from "bun";

import { probeWebGpu, srgb, until, untilPixel } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";
import { canvasAndCss, serveWrapperPage, type WrapperPage } from "./wrapper-page";

setDefaultTimeout(600_000);

/** Where the ahead-of-time compile sees the files: beside the pinned frameworks, so their packages resolve. */
const VIRTUAL = join(import.meta.dir, "../../../packages/export-checks/wrapper-page");

/**
 * Compiles each Angular file of the page ahead of time, as `ngc` does, and loads the JavaScript.
 * A file is Angular when it declares a component; the other files are bundled as they are.
 */
const angularAot: BunPlugin = {
	name: "angular-aot",
	setup(build) {
		build.onLoad({ filter: /\.ts$/ }, async ({ path }) => {
			const source = await readFile(path, "utf8");
			if (!source.includes("@Component(")) return undefined;
			const dir = dirname(path);
			const files: SourceFile[] = await Promise.all(
				(await readdir(dir))
					.filter((name) => name.endsWith(".ts"))
					.map(async (name) => ({
						path: join(VIRTUAL, name),
						contents: await readFile(join(dir, name), "utf8"),
					})),
			);
			const root = join(VIRTUAL, basename(path));
			const report = compileAngular([root], files);
			if (report.diagnostics.length > 0) {
				throw new Error(
					`the Angular compile of ${basename(path)} failed:\n${report.diagnostics.join("\n")}`,
				);
			}
			const js = report.emitted.get(root.replace(/\.ts$/, ".js"));
			if (js === undefined)
				throw new Error(`the Angular compile emitted no ${basename(path)}`);
			return { contents: js, loader: "js" };
		});
	},
};

/**
 * The app: a zoneless root component with the wrapper at gain 0.5, the renderer from the page's
 * query string, and the wrapper's `error` output recorded. It exposes itself as `window.__app`.
 */
const APP = `import "@angular/compiler";
import { ChangeDetectionStrategy, Component, provideZonelessChangeDetection, viewChild } from "@angular/core";
import { bootstrapApplication } from "@angular/platform-browser";
import { RootInterfaceComponent } from "\${WRAPPER}";

@Component({
	selector: "demo-app",
	changeDetection: ChangeDetectionStrategy.OnPush,
	imports: [RootInterfaceComponent],
	template: \`<root-interface-component [gain]="0.5" [renderer]="renderer" [pixelRatio]="pixelRatio" [maxPixels]="maxPixels" (error)="onError($event)" />\`,
})
export class App {
	readonly renderer = (new URLSearchParams(location.search).get("renderer") ?? "auto") as "auto" | "webgpu" | "webgl2";
	readonly pixelRatio = Number(new URLSearchParams(location.search).get("pixelRatio")) || undefined;
	readonly maxPixels = Number(new URLSearchParams(location.search).get("maxPixels")) || undefined;
	readonly errors: string[] = [];
	readonly wrapper = viewChild.required(RootInterfaceComponent);

	onError(message: string): void {
		this.errors.push(message);
	}
}

document.getElementById("app")?.append(document.createElement("demo-app"));
bootstrapApplication(App, { providers: [provideZonelessChangeDetection()] })
	.then((ref) => {
		(window as unknown as { __app: unknown }).__app = ref.components[0]?.instance;
	})
	.catch((error: unknown) => {
		(window as unknown as { __errors: string[] }).__errors.push(String(error));
	});
`;

const page: WrapperPage = await serveWrapperPage({
	framework: "angular",
	app: {
		file: "app.ts",
		source: (wrapper) => APP.replace("${WRAPPER}", wrapper),
	},
	plugins: [angularAot],
});
afterAll(page.stop);

// Decided before the suites are declared: which of them can run here.
const WEBGPU = await probeWebGpu(page.origin, "/?renderer=webgl2");

/** Opens the page for `renderer` (and any `extra` query text) in a view of its own, and waits for the app and the element to draw. */
async function open(renderer: string, extra = ""): Promise<Bun.WebView> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	await absorbFirstReload(view, page.origin);
	await view.navigate(`${page.origin}/?renderer=${renderer}${extra}`);
	await until(view, `window.__app !== undefined`, "the app to bootstrap");
	await until(
		view,
		`document.querySelector("root-interface").drawnWith !== undefined || document.querySelector("root-interface").hasAttribute("failed")`,
		"the element to draw or fail",
	);
	return view;
}

describe("the Angular wrapper's canvas size options", () => {
	test("pixelRatio draws the canvas at that ratio of its CSS size", async () => {
		const view = await open("webgl2", "&pixelRatio=0.5");
		try {
			const { canvas, css } = await canvasAndCss(view);
			expect(canvas).toEqual([Math.round(css[0] * 0.5), Math.round(css[1] * 0.5)]);
		} finally {
			view.close();
		}
	});

	test("maxPixels shrinks the canvas to fit, keeping its shape", async () => {
		const view = await open("webgl2", "&maxPixels=10000");
		try {
			const { canvas, css } = await canvasAndCss(view);
			expect(canvas[0] * canvas[1]).toBeLessThanOrEqual(10000);
			expect(canvas[0] / canvas[1]).toBeCloseTo(css[0] / css[1], 1);
		} finally {
			view.close();
		}
	});
});

/** The drawing checks on a page that drew with `expected`: the gain 0.5 centre pixel, and `pause()` through the wrapper. */
function wrapperChecks(renderer: string, expected: string) {
	describe(`the Angular wrapper drawn with ${expected} (renderer="${renderer}")`, () => {
		let view: Bun.WebView;

		beforeAll(async () => {
			view = await open(renderer);
		});

		afterAll(() => {
			view.close();
		});

		test(`draws the gain 0.5 centre pixel`, async () => {
			expect(
				await evaluateJson<string | null>(
					view,
					`JSON.stringify(document.querySelector("root-interface").drawnWith ?? null)`,
				),
			).toBe(expected);
			await untilPixel(view, [srgb(0.5), srgb(0.25), srgb(0.125), 255], "the gain 0.5 pixel");
		});

		test("pause() through the wrapper's component stops the element", async () => {
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(document.querySelector("root-interface").playing)`,
				),
			).toBe(true);
			await view.evaluate(`window.__app.wrapper().pause()`);
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(document.querySelector("root-interface").playing)`,
				),
			).toBe(false);
		});
	});
}

describe("the Angular wrapper's error output", () => {
	test("forwards the element's error event as its message", async () => {
		const view = await open("webgl2");
		try {
			await view.evaluate(
				`document.querySelector("root-interface").dispatchEvent(new CustomEvent("error", { detail: { message: "forced" } }))`,
			);
			await until(view, `window.__app.errors.length === 1`, "the error output to fire");
			expect(
				await evaluateJson<string[]>(view, `JSON.stringify(window.__app.errors)`),
			).toEqual(["forced"]);
		} finally {
			view.close();
		}
	});
});

wrapperChecks("webgl2", "webgl2");
if (WEBGPU) {
	wrapperChecks("webgpu", "webgpu");
}
