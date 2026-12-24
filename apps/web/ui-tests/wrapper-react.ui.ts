/**
 * The React wrapper, the export's `RootInterface` component, mounted in a React 19 page on each
 * renderer the browser gives. The page draws the root's output at gain 0.5, and the wrapper's
 * `ref` pauses, plays and seeks the element. A forced error (a `project.bin` of a newer format,
 * served by patching `fetch` in the page) reaches the component's `onError` prop.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { probeWebGpu, srgb, until, untilPixel } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";
import { canvasAndCss, serveWrapperPage } from "./wrapper-page";

setDefaultTimeout(60_000);

const page = await serveWrapperPage({
	framework: "react",
	app: {
		file: "app.tsx",
		source: (wrapper) => `import { createRoot } from "react-dom/client";
import RootInterface from "${wrapper}";

const params = new URLSearchParams(location.search);
window.__reactErrors = [];
if (params.has("newer")) {
	const fetchOriginal = window.fetch.bind(window);
	window.fetch = async (input, init) => {
		const response = await fetchOriginal(input, init);
		const url = new URL(input instanceof Request ? input.url : String(input), location.href);
		if (url.pathname !== "/project.bin") return response;
		// The file is deflated behind WGNZ: the major version is in the container it inflates to.
		const file = new Uint8Array(await response.arrayBuffer());
		const container = new Uint8Array(
			await new Response(new Blob([file.subarray(4)]).stream().pipeThrough(new DecompressionStream("deflate-raw"))).arrayBuffer(),
		);
		container[4] = 0xff;
		return new Response(container, { headers: response.headers });
	};
}
createRoot(document.getElementById("app")!).render(
	<RootInterface
		gain={0.5}
		renderer={(params.get("renderer") ?? "auto") as "auto" | "webgpu" | "webgl2"}
		pixelRatio={Number(params.get("pixelRatio")) || undefined}
		maxPixels={Number(params.get("maxPixels")) || undefined}
		onError={(event) => window.__reactErrors.push(event.detail.message)}
		ref={(handle) => {
			window.__handle = handle;
		}}
	/>,
);`,
	},
});
const { origin, stop } = page;
afterAll(stop);

// Decided before the suites are declared: which of them can run here.
const WEBGPU = await probeWebGpu(origin, "/?renderer=webgl2");

/** A page for `query`, in a view of its own, with the component drawn or failed. */
async function open(query: string): Promise<Bun.WebView> {
	const view = new Bun.WebView({ width: 800, height: 600, backend: await chromeBackend() });
	await absorbFirstReload(view, origin);
	await view.navigate(`${origin}/?${query}`);
	return view;
}

/** The drawing and handle checks, on the renderer `expected` the page draws with. */
function drawingChecks(renderer: string, expected: string) {
	describe(`the React wrapper drawn with ${expected} (renderer="${renderer}")`, () => {
		let view: Bun.WebView;

		beforeAll(async () => {
			view = await open(`renderer=${renderer}`);
			await until(
				view,
				`document.querySelector("root-interface").drawnWith === ${JSON.stringify(expected)}`,
				`the element drawing with ${expected}`,
			);
		});

		afterAll(() => {
			view.close();
		});

		test("draws the root's output at gain 0.5", async () => {
			await untilPixel(view, [srgb(0.5), srgb(0.25), srgb(0.125), 255], "the gain 0.5 pixel");
		});

		test("pause() and play() through the ref set the element's playing", async () => {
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

		test("seek(t) through the ref sets the project time", async () => {
			await view.evaluate(`window.__handle.seek(2)`);
			expect(
				await evaluateJson<number>(
					view,
					`JSON.stringify(document.querySelector("root-interface").time)`,
				),
			).toBe(2);
		});
	});
}

drawingChecks("webgl2", "webgl2");

if (WEBGPU) {
	drawingChecks("webgpu", "webgpu");
} else {
	describe("the React wrapper asked for WebGPU, where there's no adapter", () => {
		test("reaches onError with the reason", async () => {
			const view = await open("renderer=webgpu");
			try {
				await until(view, `window.__reactErrors.length > 0`, "the onError call");
				const messages = await evaluateJson<string[]>(
					view,
					`JSON.stringify(window.__reactErrors)`,
				);
				expect(messages.length).toBe(1);
			} finally {
				view.close();
			}
		});
	});
}

describe("the React wrapper's canvas size options", () => {
	test("pixelRatio draws the canvas at that ratio of its CSS size", async () => {
		const view = await open("renderer=webgl2&pixelRatio=0.5");
		try {
			await until(
				view,
				`document.querySelector("root-interface").drawnWith !== undefined`,
				"the element to draw",
			);
			const { canvas, css } = await canvasAndCss(view);
			expect(canvas).toEqual([Math.round(css[0] * 0.5), Math.round(css[1] * 0.5)]);
		} finally {
			view.close();
		}
	});

	test("maxPixels shrinks the canvas to fit, keeping its shape", async () => {
		const view = await open("renderer=webgl2&maxPixels=10000");
		try {
			await until(
				view,
				`document.querySelector("root-interface").drawnWith !== undefined`,
				"the element to draw",
			);
			const { canvas, css } = await canvasAndCss(view);
			expect(canvas[0] * canvas[1]).toBeLessThanOrEqual(10000);
			expect(canvas[0] / canvas[1]).toBeCloseTo(css[0] / css[1], 1);
		} finally {
			view.close();
		}
	});
});

describe("the React wrapper given a project of a newer format", () => {
	test("calls onError once with the reason, and the element shows its children", async () => {
		const view = await open("renderer=webgl2&newer=1");
		try {
			await until(view, `window.__reactErrors.length > 0`, "the onError call");
			const messages = await evaluateJson<string[]>(
				view,
				`JSON.stringify(window.__reactErrors)`,
			);
			expect(messages.length).toBe(1);
			expect(messages[0]).toContain("newer version");
			expect(
				await evaluateJson<boolean>(
					view,
					`JSON.stringify(document.querySelector("root-interface").hasAttribute("failed"))`,
				),
			).toBe(true);
		} finally {
			view.close();
		}
	});
});
