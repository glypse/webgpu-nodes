/**
 * The Preact wrapper, the export's `RootInterface` component, mounted in a Preact 11 page on each
 * renderer the browser gives. The page draws the root's output at gain 0.5, and the wrapper's
 * `ref` pauses, plays and seeks the element. A forced error (a `project.bin` of a newer format,
 * served by patching `fetch` in the page) reaches the component's `onError` prop.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { probeWebGpu, srgb, until, untilPixel } from "./export-page";
import { absorbFirstReload, chromeBackend, evaluateJson } from "./harness";
import { serveWrapperPage } from "./wrapper-page";

setDefaultTimeout(60_000);

const page = await serveWrapperPage({
	framework: "preact",
	app: {
		file: "app.ts",
		source: (wrapper) => `import { h, render } from "preact";
import RootInterface from "${wrapper}";

const params = new URLSearchParams(location.search);
window.__preactErrors = [];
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
render(
	h(RootInterface, {
		gain: 0.5,
		renderer: params.get("renderer") ?? "auto",
		onError: (event) => window.__preactErrors.push(event.detail.message),
		ref: (handle) => {
			window.__handle = handle;
		},
	}),
	document.getElementById("app"),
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
	describe(`the Preact wrapper drawn with ${expected} (renderer="${renderer}")`, () => {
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
	describe("the Preact wrapper asked for WebGPU, where there's no adapter", () => {
		test("reaches onError with the reason", async () => {
			const view = await open("renderer=webgpu");
			try {
				await until(view, `window.__preactErrors.length > 0`, "the onError call");
				const messages = await evaluateJson<string[]>(
					view,
					`JSON.stringify(window.__preactErrors)`,
				);
				expect(messages.length).toBe(1);
			} finally {
				view.close();
			}
		});
	});
}

describe("the Preact wrapper given a project of a newer format", () => {
	test("calls onError once with the reason, and the element shows its children", async () => {
		const view = await open("renderer=webgl2&newer=1");
		try {
			await until(view, `window.__preactErrors.length > 0`, "the onError call");
			const messages = await evaluateJson<string[]>(
				view,
				`JSON.stringify(window.__preactErrors)`,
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
