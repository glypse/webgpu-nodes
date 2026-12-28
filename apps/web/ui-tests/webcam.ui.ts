/**
 * The Webcam node in a browser, in the editor's preview and in an exported component. Chrome runs
 * with its fake camera (`--use-fake-device-for-media-stream`, a moving test pattern, and
 * `--use-fake-ui-for-media-stream`, which grants the permission), set for this file's browser
 * alone. Mirroring is checked against a stand-in stream whose left half is red and right half
 * blue, since the fake camera's picture isn't symmetrical either way. The machine's own camera is
 * never opened. Every picture the page presents is recorded: the pixels at an eighth and seven
 * eighths of the width, and the sum of a grid of them.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { type GraphProject, packBundle } from "$core";

import { exportProjectElement, PLAYER_WASM } from "./export-element";
import {
	absorbFirstReload,
	chromeBackend,
	clickText,
	evaluateJson,
	openEditor,
	openMenuWith,
	pickBundle,
	type Preview,
	REPLACE_QUESTION_SHOWN,
	startPreview,
	waitFor,
	waitForPicture,
} from "./harness";

// Before any browser starts: the launcher passes these on to Chrome.
process.env.WGN_CHROME_FLAGS = "--use-fake-device-for-media-stream --use-fake-ui-for-media-stream";

setDefaultTimeout(120_000);

const ROOT = join(import.meta.dir, "../../..");

type GraphNode = { id: string; type: string; data: object; position: { x: number; y: number } };
type Link = [string, string, string, string];

const node = (id: string, type: string, data: object = {}): GraphNode => ({
	id,
	type,
	data,
	position: { x: 0, y: 0 },
});

async function project(nodes: GraphNode[], links: Link[]): Promise<GraphProject> {
	const fixture = JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu/cursor-live/project.json")).text(),
	) as GraphProject;
	const root = fixture.definitions.__root__;
	if (!root) throw new Error("the fixture has no root");
	root.nodes = nodes;
	root.edges = links.map(([source, sourceHandle, target, targetHandle], i) => ({
		id: String(i),
		source,
		sourceHandle,
		target,
		targetHandle,
	}));
	return fixture;
}

const READ = { values: { extension: 0, interpolation: 1, level: 0 } };

/** The camera's picture on the canvas, mirrored or not. */
const camera = (mirror: "on" | "off") =>
	project(
		[
			node("out", "frag-output"),
			node("cam", "webcam", { settings: { mirror } }),
			node("read", "sample-texture", READ),
		],
		[
			["cam", "texture", "read", "texture"],
			["read", "color", "out", "color"],
		],
	);

/** Two Webcams of the one default camera, added together. */
const twoCameras = () =>
	project(
		[
			node("out", "frag-output"),
			node("a", "webcam"),
			node("b", "webcam", { settings: { mirror: "off" } }),
			node("read_a", "sample-texture", READ),
			node("read_b", "sample-texture", READ),
			node("sum", "add"),
		],
		[
			["a", "texture", "read_a", "texture"],
			["b", "texture", "read_b", "texture"],
			["read_a", "color", "sum", "operands"],
			["read_b", "color", "sum", "operands"],
			["sum", "result", "out", "color"],
		],
	);

const plain = async () =>
	JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu/smoke-uv/project.json")).text(),
	) as GraphProject;

/**
 * Records what a 2D canvas takes by `drawImage` (what a WebGL 2 renderer presents with) when
 * `window.__isTarget(canvas)` says it's the one watched, in `window.__frames`; counts the
 * requests for a camera in `window.__asked` and keeps the streams in `window.__streams`
 * (`window.__open()` counts their live tracks); with `window.__stub` set, a request is answered
 * with a stream of a canvas that is red on the left and blue on the right.
 */
const RECORD = `window.__frames = [];
window.__isTarget = () => false;
window.__asked = 0;
window.__streams = [];
window.__stub = false;
window.__refuse = false;
window.__events = [];
const draw = CanvasRenderingContext2D.prototype.drawImage;
CanvasRenderingContext2D.prototype.drawImage = function (...args) {
	const result = draw.apply(this, args);
	const canvas = this.canvas;
	if (canvas.width > 0 && window.__isTarget(canvas)) {
		const w = canvas.width, h = canvas.height;
		const at = (x, y) => [...this.getImageData(x, y, 1, 1).data].slice(0, 3);
		let sum = 0;
		for (let i = 0; i < 8; i++) for (let j = 0; j < 8; j++) sum += at(((i + 0.5) * w / 8) | 0, ((j + 0.5) * h / 8) | 0).reduce((a, b) => a + b, 0);
		window.__frames.push([...at(w >> 3, h >> 1), ...at((7 * w) >> 3, h >> 1), sum]);
	}
	return result;
};
const devices = navigator.mediaDevices;
const real = devices.getUserMedia.bind(devices);
devices.getUserMedia = async (constraints) => {
	window.__asked += 1;
	if (window.__refuse) throw new DOMException("Permission denied", "NotAllowedError");
	let stream;
	if (window.__stub) {
		const canvas = document.createElement("canvas");
		canvas.width = 64; canvas.height = 32;
		const context = canvas.getContext("2d");
		let n = 0;
		const paint = () => {
			context.fillStyle = "#f00"; context.fillRect(0, 0, 32, 32);
			context.fillStyle = "#00f"; context.fillRect(32, 0, 32, 32);
			context.fillStyle = n++ % 2 ? "#f00" : "#00f"; context.fillRect(0, 0, 1, 1);
		};
		paint();
		stream = canvas.captureStream(30);
		setInterval(paint, 33);
	} else {
		stream = await real(constraints);
	}
	window.__streams.push(stream);
	return stream;
};
window.__open = () => window.__streams.flatMap((s) => s.getTracks()).filter((t) => t.readyState === "live").length;`;

type Frame = number[];

type Page = { view: Bun.WebView };

const frames = (page: Page) => evaluateJson<Frame[]>(page.view, `JSON.stringify(window.__frames)`);
const open = (page: Page) => evaluateJson<number>(page.view, `JSON.stringify(window.__open())`);
const asked = (page: Page) => evaluateJson<number>(page.view, `JSON.stringify(window.__asked)`);

/** Waits until the latest picture's pixels at an eighth and seven eighths are `left` and `right`. */
async function untilSides(page: Page, left: number[], right: number[], what: string) {
	const near = (a: string, b: number[]) =>
		b.map((v, i) => `Math.abs(${a}[${String(i)}] - ${String(v)}) <= 6`).join(" && ");
	await waitForPicture(
		page.view,
		`(f => f && ${near("f", left)} && ${near("f.slice(3)", right)})(window.__frames.at(-1))`,
		`${what} (last picture ${JSON.stringify((await frames(page)).at(-1))})`,
	);
}

/** Waits until at least two different pictures have shown since `from`. */
async function untilMoving(page: Page, from: number, what: string) {
	await waitForPicture(
		page.view,
		`new Set(window.__frames.slice(${String(from)}).map((f) => f[6])).size >= 3 && window.__frames.at(-1)[6] > 0`,
		what,
		30_000,
	);
}

const PREVIEW = '[aria-label="Preview"] canvas';
let preview: Preview | undefined;
let editor: Bun.WebView;
const editorPage = (): Page => ({
	get view() {
		return editor;
	},
});

async function uploadProject(made: GraphProject) {
	const bundle = packBundle({ kind: "project", json: JSON.stringify(made), files: [] });
	const asked = await pickBundle(editor, Buffer.from(bundle).toString("base64"), async () => {
		await openMenuWith(editor, '[role="menubar"] button', "File", "Upload");
		await clickText(editor, '[role="menuitem"]', "Upload");
	});
	if (asked) await clickText(editor, '[role="alertdialog"] button', "Replace");
	await waitFor(
		editor,
		`!document.querySelector('[role="menu"], [role="alertdialog"], [role="menubar"] [aria-expanded="true"]') && !${REPLACE_QUESTION_SHOWN}`,
		"the menu closed",
	);
}

const RED = [255, 0, 0];
const BLUE = [0, 0, 255];

beforeAll(async () => {
	preview = await startPreview();
	editor = await openEditor(preview.origin, { renderer: "webgl2" });
	await editor.evaluate(`(() => { ${RECORD} })()`);
	await editor.evaluate(
		`window.__isTarget = (canvas) => canvas.matches(${JSON.stringify(PREVIEW)})`,
	);
});

afterAll(async () => {
	await preview?.stop();
	editor.close();
});

describe("in the editor's preview", () => {
	const page = editorPage();
	const notice = () =>
		evaluateJson<string | null>(
			editor,
			`JSON.stringify(document.querySelector('[data-notice="camera"]')?.textContent ?? null)`,
		);

	test("the camera's picture moves, and nothing asks for the camera before a project needs it", async () => {
		expect(await asked(page)).toBe(0);
		await uploadProject(await camera("on"));
		const from = (await frames(page)).length;
		try {
			await untilMoving(page, from, "the picture moving");
		} catch (error) {
			throw new Error(
				`${String(error)}; asked ${String(await asked(page))}, notice ${String(await notice())}, frames ${String((await frames(page)).length)}`,
				{ cause: error },
			);
		}
		expect(await asked(page)).toBe(1);
		expect(await open(page)).toBe(1);
	});

	test("two nodes of one camera share its stream", async () => {
		await uploadProject(await twoCameras());
		await waitForPicture(editor, `window.__open() >= 1`, "the camera open");
		expect(await open(page)).toBe(1);
		expect(await asked(page)).toBe(1);
	});

	test("a new shader keeps the stream the one before it read", async () => {
		const before = await asked(page);
		await uploadProject(await camera("off"));
		await waitForPicture(editor, `window.__open() === 1`, "the camera open");
		await uploadProject(await camera("on"));
		await untilMoving(page, (await frames(page)).length, "the picture moving");
		expect(await open(page)).toBe(1);
		expect(await asked(page)).toBe(before);
	});

	test("a camera is mirrored by default, and not when the node says so", async () => {
		// The stand-in for the camera is asked for when one opens: the one before has to close.
		await uploadProject(await plain());
		await waitForPicture(editor, `window.__open() === 0`, "every track stopped");
		await editor.evaluate(`window.__stub = true`);
		await uploadProject(await camera("off"));
		await untilSides(page, RED, BLUE, "left red and right blue, as the camera shows it");
		await uploadProject(await camera("on"));
		await untilSides(page, BLUE, RED, "left blue and right red, mirrored");
		await editor.evaluate(`window.__stub = false`);
	});

	test("the stream stops when no node reads it", async () => {
		await uploadProject(await camera("on"));
		await waitForPicture(editor, `window.__open() >= 1`, "the camera open");
		await uploadProject(await plain());
		await waitForPicture(editor, `window.__open() === 0`, "every track stopped");
	});

	test("a refusal shows the reason, and the picture stays transparent", async () => {
		await editor.evaluate(`window.__refuse = true`);
		await uploadProject(await camera("on"));
		await waitFor(
			editor,
			`document.querySelector('[data-notice="camera"]') !== null`,
			"the notice",
		);
		expect(await notice()).toContain("refused");
		expect((await frames(page)).at(-1)?.slice(0, 3)).toEqual([0, 0, 0]);
		await editor.evaluate(`window.__refuse = false`);
		await uploadProject(await plain());
		await waitFor(
			editor,
			`document.querySelector('[data-notice="camera"]') === null`,
			"the notice gone",
		);
	});
});

describe("in an exported component", () => {
	let dir: string;
	let server: Bun.Server<undefined>;
	let view: Bun.WebView;
	let origin = "";
	const problems: string[] = [];
	const elements = new Map<string, { script: string; bin: Uint8Array<ArrayBuffer> }>();
	const page = (): Page => ({ view });

	beforeAll(async () => {
		dir = await mkdtemp(join(tmpdir(), "webcam-"));
		const make = async (name: string, made: GraphProject) => {
			const built = await exportProjectElement(made, name, dir, ["webgl2"]);
			const file = built.files.get("project.bin");
			elements.set(name, {
				script: built.script,
				bin: file instanceof Uint8Array ? new Uint8Array(file) : new Uint8Array(),
			});
		};
		await make("cam-live", await camera("on"));
		await make("plain-live", await plain());
		const wasm = await Bun.file(PLAYER_WASM).bytes();
		server = Bun.serve({
			port: 0,
			fetch(request) {
				const { pathname, searchParams } = new URL(request.url);
				const type = (content: Uint8Array<ArrayBuffer> | string, kind: string) =>
					new Response(content, { headers: { "content-type": kind } });
				if (pathname === "/player-core.wasm") return type(wasm, "application/wasm");
				const [, tag, file] = pathname.split("/");
				const built = tag === undefined ? undefined : elements.get(tag);
				if (built && file === "element.js") return type(built.script, "text/javascript");
				if (built && file === "project.bin")
					return type(built.bin, "application/octet-stream");
				const which = searchParams.get("which") ?? "cam-live";
				const refuse = searchParams.has("refuse");
				return type(
					`<!doctype html><meta charset="utf-8"><script>${RECORD}\nwindow.__refuse = ${String(refuse)};\nwindow.__isTarget = (canvas) => canvas.getRootNode().host?.localName === ${JSON.stringify(which)};</script><body style="margin:0"><${which} renderer="webgl2" style="position:absolute;left:100px;top:60px;width:200px;height:100px"></${which}><script>document.querySelector(${JSON.stringify(which)}).addEventListener("cameraerror", (e) => window.__events.push(e.detail.problem));</script><script type="module" src="/${which}/element.js"></script>`,
					"text/html",
				);
			},
		});
		origin = server.url.origin;
		view = new Bun.WebView({
			width: 800,
			height: 600,
			backend: await chromeBackend(),
			console: (type, ...args) => {
				if (type === "error") problems.push(args.map(String).join(" "));
			},
		});
		await absorbFirstReload(view, origin);
	});

	afterAll(async () => {
		await server.stop(true);
		view.close();
		await rm(dir, { recursive: true, force: true });
	});

	const load = async (which: string, refuse = false) => {
		await view.navigate(`${origin}/?which=${which}${refuse ? "&refuse=1" : ""}`);
		try {
			await waitForPicture(view, `window.__frames.length > 0`, "the first picture");
		} catch (error) {
			throw new Error(`${String(error)}; console: ${problems.join(" | ")}`, { cause: error });
		}
	};

	test("a component without the node never asks for the camera", async () => {
		await load("plain-live");
		await Bun.sleep(500);
		expect(await asked(page())).toBe(0);
	});

	test("it asks when it plays, shows a moving picture, and gives the camera back when removed", async () => {
		await load("cam-live");
		await untilMoving(page(), 0, "the picture moving");
		expect(await asked(page())).toBe(1);
		expect(await open(page())).toBe(1);
		await view.evaluate(`document.querySelector("cam-live").remove()`);
		await waitForPicture(view, `window.__open() === 0`, "every track stopped");
	});

	test("pausing gives the camera back, and playing asks again", async () => {
		await load("cam-live");
		await waitForPicture(view, `window.__open() === 1`, "the camera open");
		await untilMoving(page(), 0, "the picture moving");
		await view.evaluate(`document.querySelector("cam-live").pause()`);
		await waitForPicture(view, `window.__open() === 0`, "the camera given back");
		// Drawn again while paused, it still shows the last picture.
		const drawn = (await frames(page())).length;
		await view.evaluate(`document.querySelector("cam-live").style.width = "40px"`);
		await waitForPicture(view, `window.__frames.length > ${String(drawn)}`, "a frame drawn");
		expect((await frames(page())).at(-1)?.slice(0, 3)).not.toEqual([0, 0, 0]);
		await view.evaluate(`document.querySelector("cam-live").play()`);
		await waitForPicture(view, `window.__open() === 1`, "the camera open again");
	});

	test("a refusal is told by an event and a property, and the picture is transparent", async () => {
		await load("cam-live", true);
		await waitForPicture(view, `window.__events.length > 0`, "the event");
		expect(await evaluateJson<string[]>(view, `JSON.stringify(window.__events)`)).toEqual([
			"refused",
		]);
		expect(
			await evaluateJson<string>(
				view,
				`JSON.stringify(document.querySelector("cam-live").cameraProblem)`,
			),
		).toBe("refused");
		expect((await frames(page())).at(-1)?.slice(0, 3)).toEqual([0, 0, 0]);
	});
});
