/**
 * A tracked component on someone else's page, when something it needs is refused: the picture is
 * still drawn where the player can draw, and the element says what went wrong once, as one
 * `trackingerror` with its `trackingProblem`. A camera the page refuses is `cameraerror` alone.
 * The component's files come from one origin, the page from another, as in `tracking-export.ui.ts`.
 *
 * The page's policy is the test's own, per case: `worker-src 'none'`, `connect-src` without the
 * tracking files' addresses, and no `'wasm-unsafe-eval'` (the player can't start, and the element
 * says so). A model that is missing (404), files without CORS, and a points file that is missing
 * are the component's own answers.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { evaluateJson, openEditor, type Preview, startPreview } from "./harness";
import {
	type Component,
	exportZip,
	type MetricsListener,
	metricsListener,
	openElement,
	type Page,
	type PageOptions,
	serveComponent,
	servePage,
	slideClip,
	TAG,
	trackedVideo,
	unpack,
} from "./tracking-export-page";
import { fixturePicture, letterboxed, tracked, upload } from "./tracking-page";

setDefaultTimeout(240_000);

/** The clip the camera reads: the picture fitted to the left of 640 by 480, repeated. */
const CLIP_FRAMES = 30;
/** The points file the video's component reads. */
const POINTS = "points/0.points";
/** The hand model the camera's tracker loads. */
const HAND_MODEL = "tracking/models/hand_landmarker.task";

let preview: Preview | undefined;
let editor: Bun.WebView | undefined;
let metrics: MetricsListener | undefined;
let clipDir: string | undefined;
let camera = new Map<string, Uint8Array<ArrayBuffer>>();
let video = new Map<string, Uint8Array<ArrayBuffer>>();

beforeAll(async () => {
	// The flags name the fake camera's clip, and map the metrics host, before any browser starts.
	clipDir = mkdtempSync(join(tmpdir(), "tracking-export-refusals-"));
	const clip = join(clipDir, "pointing-up.mjpeg");
	metrics = metricsListener();
	process.env.WGN_CHROME_FLAGS = `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream --use-file-for-fake-video-capture=${clip} ${metrics.flag}`;
	await metrics.prove();
	preview = await startPreview();
	const made = await letterboxed(
		await fixturePicture("mediapipe-pointing-up.jpg"),
		preview.origin,
	);
	writeFileSync(
		clip,
		Buffer.concat(Array.from({ length: CLIP_FRAMES }, () => Buffer.from(made.left, "base64"))),
	);
	editor = await openEditor(preview.origin, { renderer: "webgl2" }, "/editor?test-handles");
	await upload(editor, await tracked("on"));
	camera = await unpack(
		await exportZip(editor, {
			tag: TAG,
			renderers: ["webgl2"],
			language: "javascript",
			mode: "inline",
			framework: null,
			touch: "scroll",
		}),
	);
	const clipOfVideo = await slideClip(editor, Buffer.from(made.left, "base64"));
	await upload(editor, await trackedVideo(clipOfVideo.asset), [
		[clipOfVideo.asset.file, clipOfVideo.bytes],
	]);
	// The clip's analysis is written into the export's points file.
	await editor.evaluate(`window.wgn.preview.filesReady()`);
	video = await unpack(
		await exportZip(editor, {
			tag: TAG,
			renderers: ["webgl2"],
			language: "javascript",
			mode: "inline",
			framework: null,
			touch: "scroll",
		}),
	);
});

afterAll(async () => {
	editor?.close();
	await preview?.stop();
	metrics?.stop();
	if (clipDir) rmSync(clipDir, { recursive: true, force: true });
});

/**
 * The page's `<meta>` policy for a component served from `origin`: its scripts, its workers, and
 * the addresses a fetch may reach (`'self'` and each of `allowed`, the component's paths).
 */
function policy(
	origin: string,
	allowed: string[],
	parts: { workers?: string; wasm?: boolean } = {},
): string {
	const script = `script-src ${origin} 'unsafe-inline'${parts.wasm === false ? "" : " 'wasm-unsafe-eval'"}`;
	const worker = `worker-src ${parts.workers ?? "blob:"}`;
	const connect = `connect-src 'self' ${allowed.map((path) => `${origin}/${path}`).join(" ")}`;
	return [script, worker, connect].join("; ");
}

/** The files of `exported` that aren't under `tracking/`: what the page's own fetches reach. */
function pagePaths(exported: Map<string, Uint8Array<ArrayBuffer>>): string[] {
	return [...exported.keys()].filter((path) => !path.startsWith("tracking/"));
}

/** What the element reports: its `trackingerror` and `cameraerror` events, and its problem properties. */
async function reportsOf(view: Bun.WebView) {
	return evaluateJson<{
		events: { type: string; detail: { problem?: string; message?: string } | null }[];
		trackingProblem: unknown;
		cameraProblem: unknown;
		failed: boolean;
		drawn: boolean;
	}>(
		view,
		`JSON.stringify({
			events: window.__events,
			trackingProblem: document.querySelector(${JSON.stringify(TAG)}).trackingProblem ?? null,
			cameraProblem: document.querySelector(${JSON.stringify(TAG)}).cameraProblem ?? null,
			failed: document.querySelector(${JSON.stringify(TAG)}).hasAttribute("failed"),
			drawn: document.querySelector(${JSON.stringify(TAG)}).drawnWith !== undefined,
		})`,
	);
}

/** Opens a page of `component` with `options`, and reports what the element says. */
async function report(component: Component, options: PageOptions) {
	const page: Page = servePage(component.origin);
	const view = await openElement(page, options);
	try {
		// Past the first analysis: a tracker's failure comes after its worker or files are asked for.
		await Bun.sleep(2500);
		return await reportsOf(view);
	} finally {
		view.close();
		await component.stop();
		await page.stop();
	}
}

describe("a tracked component whose tracking is refused", () => {
	test("the worker refused by the page's policy: the picture is drawn, and one trackingerror says why", async () => {
		const component = serveComponent(camera);
		const answer = await report(component, {
			csp: policy(component.origin, [...camera.keys()], { workers: "'none'" }),
		});
		expect(answer.drawn).toBe(true);
		expect(answer.events.filter((event) => event.type === "trackingerror")).toHaveLength(1);
		expect(answer.trackingProblem).toEqual({
			problem: "worker",
			message:
				"This page's policy doesn't allow the tracking worker. Its worker-src (or script-src) must allow blob:, which is how the worker is started.",
		});
	});

	test("a model missing (404): the picture is drawn, and one trackingerror says why", async () => {
		const component = serveComponent(camera);
		component.missing.add(HAND_MODEL);
		const answer = await report(component, {});
		expect(answer.drawn).toBe(true);
		expect(answer.events.filter((event) => event.type === "trackingerror")).toHaveLength(1);
		expect(answer.trackingProblem).toEqual({
			problem: "files",
			message:
				"A tracking file couldn't be loaded: it is missing at its address, or that server doesn't let this page read it. Reload the page to try again.",
		});
	});

	test("files without CORS: the picture is drawn, and one trackingerror says why", async () => {
		const component = serveComponent(camera);
		component.cors = (path) => !path.startsWith("tracking/");
		const answer = await report(component, {});
		expect(answer.drawn).toBe(true);
		expect(answer.events.filter((event) => event.type === "trackingerror")).toHaveLength(1);
		expect(answer.trackingProblem).toEqual({
			problem: "files",
			message:
				"A tracking file couldn't be loaded: it is missing at its address, or that server doesn't let this page read it. Reload the page to try again.",
		});
	});

	test("a points file missing: the picture is drawn, and one trackingerror says why", async () => {
		const component = serveComponent(video);
		component.missing.add(POINTS);
		const answer = await report(component, {});
		expect(answer.drawn).toBe(true);
		expect(answer.events.filter((event) => event.type === "trackingerror")).toHaveLength(1);
		expect(answer.trackingProblem).toMatchObject({ problem: "points" });
		expect((answer.trackingProblem as { message: string }).message).toMatch(
			/^The points file couldn't be loaded: \S+\/points\/0\.points isn't served \(HTTP 404\)\.$/,
		);
	});

	test("connect-src without the tracking files' addresses: the picture is drawn, and one trackingerror says why", async () => {
		const component = serveComponent(camera);
		const answer = await report(component, {
			csp: policy(component.origin, pagePaths(camera)),
		});
		expect(answer.drawn).toBe(true);
		expect(answer.events.filter((event) => event.type === "trackingerror")).toHaveLength(1);
		expect(answer.trackingProblem).toEqual({
			problem: "files",
			message:
				"A tracking file couldn't be loaded: it is missing at its address, or that server doesn't let this page read it. Reload the page to try again.",
		});
	});

	test("the camera refused: cameraerror alone, and the picture drawn", async () => {
		const component = serveComponent(camera);
		const answer = await report(component, { denyCamera: true });
		expect(answer.drawn).toBe(true);
		expect(answer.events.filter((event) => event.type === "cameraerror")).toHaveLength(1);
		expect(answer.events.filter((event) => event.type === "trackingerror")).toHaveLength(0);
		expect(answer.cameraProblem).toBe("refused");
	});

	test("no 'wasm-unsafe-eval': the player can't start, and the element says so", async () => {
		const component = serveComponent(camera);
		const answer = await report(component, {
			csp: policy(component.origin, pagePaths(camera), { wasm: false }),
		});
		expect(answer.drawn).toBe(false);
		expect(answer.failed).toBe(true);
		expect(answer.events.filter((event) => event.type === "error")).toHaveLength(1);
	});
});

describe("the files of the tracked exports", () => {
	test("the camera export's files are its element, its project, its tracking and its player, and nothing else", () => {
		const names = [...camera.keys()].filter((path) => !path.startsWith("player/")).sort();
		expect(names).toEqual(
			[
				`${TAG}.js`,
				"project.bin",
				"tracking/README.md",
				"tracking/licenses/LICENSE",
				"tracking/licenses/MODELS.txt",
				"tracking/licenses/NOTICE",
				HAND_MODEL,
				"tracking/wasm/vision_wasm_internal.js",
				"tracking/wasm/vision_wasm_internal.wasm",
				"tracking/worker.js",
			].sort(),
		);
		expect([...camera.keys()].filter((path) => path.startsWith("assets/"))).toEqual([]);
	});

	test("the README names the files the zip has, and the policy it asks of the page", () => {
		const readme = new TextDecoder().decode(camera.get("tracking/README.md"));
		for (const name of [
			"tracking/worker.js",
			"tracking/licenses/LICENSE",
			"tracking/licenses/NOTICE",
			"tracking/licenses/MODELS.txt",
			HAND_MODEL,
		]) {
			expect(camera.has(name), name).toBe(true);
		}
		expect(readme).toContain("`worker.js`");
		expect(readme).toContain("`licenses/LICENSE`");
		expect(readme).toContain("`licenses/NOTICE`");
		expect(readme).toContain("`licenses/MODELS.txt`");
		expect(readme).toContain("`models/`");
		// The policy the README asks for is the one case 4 shows the element needs.
		expect(readme).toContain("`'wasm-unsafe-eval'`");
		expect(readme).toContain("`worker-src` (or `script-src`) allows `blob:`");
		expect(readme).toContain("`Access-Control-Allow-Origin`");
	});

	test("a video's export carries its points and its player, and no tracking files and no assets", () => {
		const names = [...video.keys()].filter((path) => !path.startsWith("player/")).sort();
		expect(names).toEqual([`${TAG}.js`, "points/0.points", "project.bin"].sort());
	});
});
