/**
 * A tracked video on someone else's page, exported in both modes: the component's points file is
 * the editor's analysis of the clip, read at the time the element is at. The editor makes the
 * clip, the zip (`componentZip`) of the project, and the component's files come from one origin
 * with CORS; the page is on another origin, with no policy. Nothing is tracked by a worker in the
 * element: no worker is made, and no file under `tracking/` is in the zip or asked for.
 *
 * - At four times, the element's centre pixel is the editor's, within 2 steps of each channel: the
 *   tip is where the clip puts it, for each mode.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { screenCentre } from "./export-page";
import { evaluateJson, openEditor, type Preview, startPreview } from "./harness";
import {
	bundleNpm,
	type Component,
	editorAt,
	exportZip,
	type MetricsListener,
	metricsListener,
	openElement,
	type Page,
	playerWasm,
	PX_PER_SECOND,
	serveComponent,
	servePage,
	slideClip,
	TAG,
	trackedVideo,
	unpack,
	untilTip,
} from "./tracking-export-page";
import { fixturePicture, letterboxed, TIP, TOLERANCE_PX, upload } from "./tracking-page";

setDefaultTimeout(240_000);

/** The times the element is paused at, each drawn and compared with the editor's pixel. */
const TIMES = [0.3, 0.9, 1.5, 1.8];
/** The exports, by their mode: the language each is written in, as the editor's dialog names them. */
const MODES = [
	{ mode: "inline", language: "javascript" },
	{ mode: "npm", language: "typescript" },
] as const;
/** The largest difference of a channel between the editor's pixel and the element's, in steps. */
const STEPS = 2;

let preview: Preview | undefined;
let editor: Bun.WebView | undefined;
let metrics: MetricsListener | undefined;
const files = new Map<string, Map<string, Uint8Array<ArrayBuffer>>>();
/** The editor's centre pixel at each of TIMES. */
const editorPixels = new Map<number, number[]>();

beforeAll(async () => {
	// The flag that maps the metrics host is in place before any browser starts, and proven first.
	metrics = metricsListener();
	process.env.WGN_CHROME_FLAGS = metrics.flag;
	await metrics.prove();
	preview = await startPreview();
	const made = await letterboxed(
		await fixturePicture("mediapipe-pointing-up.jpg"),
		preview.origin,
	);
	editor = await openEditor(preview.origin, { renderer: "webgl2" }, "/editor?test-handles");
	const clip = await slideClip(editor, Buffer.from(made.left, "base64"));
	await upload(editor, await trackedVideo(clip.asset), [[clip.asset.file, clip.bytes]]);
	// The clip's analysis is done before the editor's picture is read at any time.
	await editor.evaluate(`window.wgn.preview.filesReady()`);
	for (const seconds of TIMES) {
		const place = { x: TIP.x + PX_PER_SECOND * seconds, y: TIP.y };
		editorPixels.set(seconds, await editorAt(editor, seconds, place, TOLERANCE_PX));
	}
	for (const { mode, language } of MODES) {
		const zip = await exportZip(editor, {
			tag: TAG,
			renderers: ["webgl2"],
			language,
			mode,
			framework: null,
			touch: "scroll",
		});
		const unpacked = await unpack(zip);
		if (mode === "npm") {
			// The site's bundler: the element's module, and the player's binary it loads beside it.
			const source = unpacked.get(`${TAG}.ts`);
			if (!source) throw new Error("the npm export has no element source");
			const bundle = await bundleNpm(new TextDecoder().decode(source), TAG);
			unpacked.set(`${TAG}.js`, new TextEncoder().encode(bundle));
			unpacked.set("wasm/player-core.wasm", await playerWasm());
		}
		files.set(mode, unpacked);
	}
});

afterAll(async () => {
	editor?.close();
	await preview?.stop();
	metrics?.stop();
});

/** Pauses the element at `seconds`: the frame there is what it draws, and stays. */
async function seekTo(view: Bun.WebView, seconds: number): Promise<void> {
	const element = `document.querySelector(${JSON.stringify(TAG)})`;
	await view.evaluate(
		`(() => { const el = ${element}; el.pause(); el.seek(${String(seconds)}); })()`,
	);
}

for (const { mode } of MODES) {
	describe(`the tracked video, ${mode} export`, () => {
		test("the points at four times are the editor's, no worker is made and no tracking file is asked for", async () => {
			const exported = files.get(mode);
			if (!exported) throw new Error(`no ${mode} export`);
			const component: Component = serveComponent(exported);
			const page: Page = servePage(component.origin);
			const view = await openElement(page);
			try {
				for (const seconds of TIMES) {
					const place = { x: TIP.x + PX_PER_SECOND * seconds, y: TIP.y };
					await seekTo(view, seconds);
					await untilTip(view, place, `${mode} at ${String(seconds)} s`);
					const drawn = await screenCentre(view, TAG);
					const want = editorPixels.get(seconds) ?? [];
					const differences = want
						.slice(0, 3)
						.map((channel, i) => Math.abs(channel - (drawn?.[i] ?? NaN)));
					expect(
						Math.max(...differences),
						`${mode} at ${String(seconds)} s: the element ${JSON.stringify(drawn)}, the editor ${JSON.stringify(want)}`,
					).toBeLessThanOrEqual(STEPS);
				}
				expect(
					await evaluateJson<number>(view, `JSON.stringify(window.__workersMade)`),
				).toBe(0);
				expect(component.requests.filter((path) => path.startsWith("tracking/"))).toEqual(
					[],
				);
				expect([...exported.keys()].filter((path) => path.startsWith("tracking/"))).toEqual(
					[],
				);
				// The video is only tracked: its file is in neither the zip nor the requests.
				expect([...exported.keys()].filter((path) => path.startsWith("assets/"))).toEqual(
					[],
				);
				expect(component.requests.filter((path) => path.startsWith("assets/"))).toEqual([]);
				expect(
					await evaluateJson<unknown[]>(view, `JSON.stringify(window.__events)`),
				).toEqual([]);
			} finally {
				view.close();
				await component.stop();
				await page.stop();
			}
		});
	});
}
