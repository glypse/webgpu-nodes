/**
 * The Cursor node in a browser, with synthetic pointer events: in the editor's preview and in an
 * exported component. The project paints red the pointer's x (clamped), green whether it is inside
 * the canvas and blue whether the left button is down; every picture the page presents is
 * recorded, so a click that lasts less than a frame still has to show.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { type GraphProject, packBundle } from "$core";

import { exportProjectElement, PLAYER_WASM } from "./export-element";
import { srgb } from "./export-page";
import {
	absorbFirstReload,
	chromeBackend,
	clickText,
	drag,
	evaluateJson,
	openEditor,
	openMenuWith,
	pickBundle,
	type Preview,
	REPLACE_QUESTION_SHOWN,
	settledCenterOf,
	startPreview,
	waitFor,
	waitForPicture,
} from "./harness";

setDefaultTimeout(120_000);

const ROOT = join(import.meta.dir, "../../..");
const TAG = "cursor-live";

/** The GPU fixture `cursor-live`, with green showing `inside` in place of the y position. */
async function project(): Promise<GraphProject> {
	const fixture = JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu/cursor-live/project.json")).text(),
	) as GraphProject;
	const root = fixture.definitions.__root__;
	if (!root) throw new Error("the fixture has no root");
	const switchNode = (id: string) => ({
		id,
		type: "switch",
		data: { values: { false: 0, true: 1 } },
		position: { x: 0, y: 0 },
	});
	root.nodes.push(switchNode("inside"));
	root.edges = root.edges
		.filter((edge) => edge.id !== "3")
		.concat([
			{
				id: "inside-in",
				source: "cursor",
				target: "inside",
				sourceHandle: "inside",
				targetHandle: "condition",
			},
			{
				id: "inside-out",
				source: "inside",
				target: "color",
				sourceHandle: "result",
				targetHandle: "y",
			},
		]);
	return fixture;
}

/**
 * Records the centre pixel of every picture a 2D canvas takes by `drawImage` (what a WebGL 2
 * renderer presents with) when `window.__isTarget(canvas)` says it's the one watched, in
 * `window.__frames`; and the listeners on the window that a cursor needs, in `window.__listening`.
 */
const RECORD = `window.__frames = [];
window.__isTarget = () => false;
const draw = CanvasRenderingContext2D.prototype.drawImage;
CanvasRenderingContext2D.prototype.drawImage = function (...args) {
	const result = draw.apply(this, args);
	const canvas = this.canvas;
	if (canvas.width > 0 && window.__isTarget(canvas)) {
		window.__frames.push([...this.getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data].slice(0, 3));
	}
	return result;
};
const CURSOR = /^(pointer|wheel|blur)/;
const listeners = new Set();
const add = EventTarget.prototype.addEventListener;
EventTarget.prototype.addEventListener = function (type, callback, options) {
	if (this === window && CURSOR.test(type)) listeners.add(type + ":" + String(callback));
	return add.call(this, type, callback, options);
};
const remove = EventTarget.prototype.removeEventListener;
EventTarget.prototype.removeEventListener = function (type, callback, options) {
	if (this === window && CURSOR.test(type)) listeners.delete(type + ":" + String(callback));
	return remove.call(this, type, callback, options);
};
window.__listening = () => listeners.size;`;

/** A pointer event of the primary mouse on the window, as a page script. */
function pointer(type: string, x: number, y: number, buttons = 0): string {
	return `window.dispatchEvent(new PointerEvent(${JSON.stringify(type)}, { clientX: ${String(x)}, clientY: ${String(y)}, buttons: ${String(buttons)}, isPrimary: true, pointerType: "mouse", bubbles: true, cancelable: true }))`;
}

type Rgb = [number, number, number];

/** What a suite does on its page, whichever page that is. */
type Page = {
	view: Bun.WebView;
	/** The canvas' box in client pixels. */
	box: () => Promise<{ left: number; top: number; right: number; bottom: number }>;
};

async function frames(page: Page): Promise<Rgb[]> {
	return evaluateJson<Rgb[]>(page.view, `JSON.stringify(window.__frames)`);
}

/** The picture presented last. */
async function shown(page: Page): Promise<Rgb | undefined> {
	return (await frames(page)).at(-1);
}

/** Waits until the picture shown is `expected`, within 2 of 255. */
async function untilShown(page: Page, expected: Rgb, what: string) {
	const [r, g, b] = expected;
	await waitForPicture(
		page.view,
		`(([pr, pg, pb]) => Math.abs(pr - ${String(r)}) <= 2 && Math.abs(pg - ${String(g)}) <= 2 && Math.abs(pb - ${String(b)}) <= 2)(window.__frames.at(-1) ?? [-9, -9, -9])`,
		`${what} (shown ${JSON.stringify(await shown(page))}, wanted ${expected.join(",")})`,
	);
}

/**
 * Runs `script` (the events) in the page, and gives back the pictures presented after it, once
 * `count` presses have shown and the button is up again, and a few frames more.
 */
async function presented(page: Page, script: string, count: number): Promise<Rgb[]> {
	const before = (await frames(page)).length;
	await page.view.evaluate(`(() => { ${script} })()`);
	const deadline = Date.now() + 10_000;
	while (Date.now() < deadline) {
		const seen = (await frames(page)).slice(before);
		if (presses(seen, 0) >= count && seen.at(-1)?.[2] === 0) break;
		await Bun.sleep(50);
	}
	await page.view.evaluate(
		`new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(r))))`,
	);
	return (await frames(page)).slice(before);
}

/** How many times blue goes up in `pictures`: each is a press seen. */
function presses(pictures: readonly Rgb[], from: number): number {
	let count = 0;
	let last = from;
	for (const [, , b] of pictures) {
		if (b > 128 && last <= 128) count += 1;
		last = b;
	}
	return count;
}

function behaves(name: string, open: () => Promise<Page>) {
	describe(name, () => {
		let page: Page;
		beforeAll(async () => {
			page = await open();
		});

		test("the position, and whether the pointer is inside, are the canvas' own, inside, outside and across its edge", async () => {
			const box = await page.box();
			const width = box.right - box.left;
			const middle = (box.top + box.bottom) / 2;
			const at = (x: number, y = middle) => pointer("pointermove", x, y);
			const uv = (x: number) => srgb((x - box.left) / width);
			await page.view.evaluate(at(box.left + width * 0.25));
			await untilShown(page, [srgb(0.25), 255, 0], "the pointer a quarter in");
			await page.view.evaluate(at(box.left + width * 0.75));
			await untilShown(page, [srgb(0.75), 255, 0], "the pointer three quarters in");
			// The far edge is outside, the pixel before it inside.
			await page.view.evaluate(at(box.right - 1));
			await untilShown(page, [uv(box.right - 1), 255, 0], "the pointer in the last pixel");
			await page.view.evaluate(at(box.right + 1));
			await untilShown(page, [255, 0, 0], "the pointer just outside");
			await page.view.evaluate(at(box.left + 1));
			await untilShown(page, [uv(box.left + 1), 255, 0], "the pointer in the first pixel");
			await page.view.evaluate(at(box.left + width / 2, box.top - 1));
			await untilShown(page, [srgb(0.5), 0, 0], "the pointer just above");
			await page.view.evaluate(at(box.left + width / 2, box.bottom + 1));
			await untilShown(page, [srgb(0.5), 0, 0], "the pointer just below");
			await page.view.evaluate(at(box.left + width / 2));
			await untilShown(page, [srgb(0.5), 255, 0], "the pointer back in");
		});

		test("a click shorter than a frame is never missed, and two between frames are two", async () => {
			const box = await page.box();
			const x = (box.left + box.right) / 2;
			const y = (box.top + box.bottom) / 2;
			const click = `${pointer("pointerdown", x, y, 1)}; ${pointer("pointerup", x, y)};`;
			expect(presses(await presented(page, click, 1), 0)).toBe(1);
			expect(presses(await presented(page, click + click, 2), 0)).toBe(2);
			// Ten, one after the other, each in a frame of its own.
			expect(presses(await presented(page, click.repeat(10), 10), 0)).toBe(10);
		});

		test("a drag out of the window and back keeps the button down, and the release outside lets go", async () => {
			const box = await page.box();
			const x = (box.left + box.right) / 2;
			const y = (box.top + box.bottom) / 2;
			await page.view.evaluate(pointer("pointerdown", x, y, 1));
			await untilShown(page, [srgb(0.5), 255, 255], "the button down");
			await page.view.evaluate(pointer("pointermove", -40, -40, 1));
			await untilShown(page, [0, 0, 255], "the drag out of the window");
			await page.view.evaluate(pointer("pointermove", x, y, 1));
			await untilShown(page, [srgb(0.5), 255, 255], "the drag back");
			await page.view.evaluate(
				`(() => { ${pointer("pointermove", -40, -40, 1)}; ${pointer("pointerup", -40, -40)} })()`,
			);
			await untilShown(page, [0, 0, 0], "the button let go outside the window");
			await page.view.evaluate(pointer("pointermove", x, y));
			await untilShown(page, [srgb(0.5), 255, 0], "the pointer back");
		});

		test("the page's own use of the pointer is untouched: the events are not cancelled", async () => {
			const box = await page.box();
			const x = (box.left + box.right) / 2;
			const y = (box.top + box.bottom) / 2;
			const cancelled = await evaluateJson<boolean[]>(
				page.view,
				`JSON.stringify([${pointer("pointerdown", x, y, 1)}, ${pointer("pointermove", x, y, 1)}, ${pointer("pointerup", x, y)}])`,
			);
			expect(cancelled).toEqual([true, true, true]);
		});
	});
}

/** The editor, with the project loaded, at its preview. */
const PREVIEW = '[aria-label="Preview"] canvas';

let preview: Preview | undefined;
let editor: Bun.WebView;

async function uploadProject() {
	const json = JSON.stringify(await project());
	const bundle = packBundle({ kind: "project", json, files: [] });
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

const editorPage = (): Page => ({
	view: editor,
	box: () =>
		evaluateJson(
			editor,
			`JSON.stringify(document.querySelector(${JSON.stringify(PREVIEW)}).getBoundingClientRect())`,
		),
});

beforeAll(async () => {
	preview = await startPreview();
	editor = await openEditor(preview.origin, { renderer: "webgl2" });
	await editor.evaluate(`(() => { ${RECORD} })()`);
	await editor.evaluate(
		`window.__isTarget = (canvas) => canvas.matches(${JSON.stringify(PREVIEW)})`,
	);
	await uploadProject();
});

afterAll(async () => {
	await preview?.stop();
	editor.close();
});

behaves("the cursor in the editor's preview", () => Promise.resolve(editorPage()));

describe("the editor's preview, while paused", () => {
	const pause = async () => {
		const at = await settledCenterOf(editor, '[title^="Pause"]');
		await editor.click(at.x, at.y);
	};
	const play = async () => {
		const at = await settledCenterOf(editor, '[title^="Play"]');
		await editor.click(at.x, at.y);
	};
	test("a change to a value the project reads draws the frame again, and a click shows its press and its release", async () => {
		const p = editorPage();
		const box = await p.box();
		const width = box.right - box.left;
		const middle = (box.top + box.bottom) / 2;
		await pause();
		try {
			await editor.evaluate(pointer("pointermove", box.left + width * 0.25, middle));
			await untilShown(p, [srgb(0.25), 255, 0], "the move drawn while paused");
			const x = box.left + width * 0.5;
			const click = `${pointer("pointerdown", x, middle, 1)}; ${pointer("pointerup", x, middle)};`;
			const pictures = await presented(p, click, 1);
			expect(presses(pictures, 0)).toBe(1);
			// Nothing draws on its own after that.
			const count = (await frames(p)).length;
			await editor.evaluate(`new Promise((r) => setTimeout(r, 300))`);
			expect((await frames(p)).length).toBe(count);
		} finally {
			await play();
		}
	});

	test("a drag on the preview still pans it", async () => {
		const p = editorPage();
		const before = await p.box();
		const from = { x: before.left + 30, y: (before.top + before.bottom) / 2 };
		await drag(editor, from, { x: from.x + 40, y: from.y });
		const after = await p.box();
		expect(Math.round(after.left - before.left)).toBe(40);
	});
});

describe("the cursor in an exported component", () => {
	let dir: string;
	let server: Bun.Server<undefined>;
	let view: Bun.WebView;
	let origin = "";
	const problems: string[] = [];

	beforeAll(async () => {
		dir = await mkdtemp(join(tmpdir(), "cursor-"));
		const cursor = await exportProjectElement(await project(), TAG, dir);
		const plainProject = JSON.parse(
			await Bun.file(join(ROOT, "fixtures/gpu/smoke-uv/project.json")).text(),
		) as GraphProject;
		const plain = await exportProjectElement(plainProject, "plain-live", dir);
		const wasm = await Bun.file(PLAYER_WASM).bytes();
		const bin = (files: Map<string, Uint8Array | string>) => {
			const file = files.get("project.bin");
			return file instanceof Uint8Array ? new Uint8Array(file) : new Uint8Array();
		};
		server = Bun.serve({
			port: 0,
			fetch(request) {
				const { pathname, searchParams } = new URL(request.url);
				const type = (content: Uint8Array<ArrayBuffer> | string, kind: string) =>
					new Response(content, { headers: { "content-type": kind } });
				if (pathname === "/player-core.wasm") return type(wasm, "application/wasm");
				if (pathname === "/cursor/element.js")
					return type(cursor.script, "text/javascript");
				if (pathname === "/plain/element.js") return type(plain.script, "text/javascript");
				if (pathname === "/cursor/project.bin")
					return type(bin(cursor.files), "application/octet-stream");
				if (pathname === "/plain/project.bin")
					return type(bin(plain.files), "application/octet-stream");
				const which = searchParams.get("which") ?? "cursor";
				const tag = which === "cursor" ? TAG : "plain-live";
				const box = "position:absolute;left:100px;top:60px;width:200px;height:100px";
				return type(
					`<!doctype html><meta charset="utf-8"><script>${RECORD}\nwindow.__isTarget = (canvas) => canvas.getRootNode().host?.localName === ${JSON.stringify(tag)};</script><body style="margin:0"><${tag} renderer="webgl2" style="${box}"></${tag}><script type="module" src="/${which}/element.js"></script>`,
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

	const open = async (which: string) => {
		await view.navigate(`${origin}/?which=${which}`);
		const tag = which === "cursor" ? TAG : "plain-live";
		try {
			await waitForPicture(view, `window.__frames.length > 0`, "the first picture");
		} catch (error) {
			const state = await evaluateJson<string>(
				view,
				`JSON.stringify(JSON.stringify({ drawnWith: document.querySelector(${JSON.stringify(tag)})?.drawnWith ?? null, failed: document.querySelector(${JSON.stringify(tag)})?.hasAttribute("failed"), errors: window.__errors ?? null }))`,
			);
			throw new Error(`${String(error)}: ${state}; console: ${problems.join(" | ")}`, {
				cause: error,
			});
		}
		return tag;
	};
	const page = (tag: string): Page => ({
		view,
		box: () =>
			evaluateJson(
				view,
				`JSON.stringify(document.querySelector(${JSON.stringify(tag)}).getBoundingClientRect())`,
			),
	});

	test("a component without the node has no listener at all", async () => {
		await open("plain");
		expect(await evaluateJson<number>(view, `JSON.stringify(window.__listening())`)).toBe(0);
	});

	behaves("the component", async () => page(await open("cursor")));

	test("it listens only while it plays, and removing it leaves no listener", async () => {
		const tag = await open("cursor");
		const listening = () => evaluateJson<number>(view, `JSON.stringify(window.__listening())`);
		await untilShown(page(tag), [srgb(0.5), 0, 0], "the first picture, the pointer unseen");
		expect(await listening()).toBeGreaterThan(0);
		// Paused, it listens to nothing; playing again, it does.
		await view.evaluate(`document.querySelector(${JSON.stringify(tag)}).pause()`);
		expect(await listening()).toBe(0);
		await view.evaluate(`document.querySelector(${JSON.stringify(tag)}).play()`);
		expect(await listening()).toBeGreaterThan(0);
		await view.evaluate(`document.querySelector(${JSON.stringify(tag)}).remove()`);
		expect(await listening()).toBe(0);
	});
});
