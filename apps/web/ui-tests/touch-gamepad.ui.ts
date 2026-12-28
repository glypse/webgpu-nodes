/**
 * The Touch and Gamepad nodes in a browser: in the editor's preview and in an exported component.
 * One project paints the first three fingers' `down` as red, green and blue; another paints a
 * gamepad's south button as red, its left stick's x (after the dead zone) as green and whether it
 * is connected as blue. Every picture the page presents is recorded, so a tap shorter than a
 * frame still has to show. Fingers are synthetic pointer events, and real touches from the
 * DevTools protocol where the browser's own scrolling matters.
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
const TOUCH_TAG = "touch-live";
const PAD_TAG = "pad-live";

type GraphNode = { id: string; type: string; data: object; position: { x: number; y: number } };
type Link = [string, string, string, string];

/** The fixture `cursor-live`'s project, with its graph replaced by `nodes` and `links`. */
async function project(nodes: GraphNode[], links: Link[]): Promise<GraphProject> {
	const fixture = JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu/cursor-live/project.json")).text(),
	) as GraphProject;
	const root = fixture.definitions.__root__;
	if (!root) throw new Error("the fixture has no root");
	root.nodes = nodes.map((node) => ({ ...node, position: { x: 0, y: 0 } }));
	root.edges = links.map(([source, sourceHandle, target, targetHandle], i) => ({
		id: String(i),
		source,
		sourceHandle,
		target,
		targetHandle,
	}));
	return fixture;
}

const node = (id: string, type: string, values?: object): GraphNode => ({
	id,
	type,
	data: values ? { values } : {},
	position: { x: 0, y: 0 },
});
const flag = (id: string) => node(id, "switch", { false: 0, true: 1 });

/** Red, green and blue are whether fingers 0, 1 and 2 are down. */
const fingers = () =>
	project(
		[
			node("out", "frag-output"),
			node("t0", "touch", { index: 0 }),
			node("t1", "touch", { index: 1 }),
			node("t2", "touch", { index: 2 }),
			flag("f0"),
			flag("f1"),
			flag("f2"),
			node("color", "declare", { w: 1, x: 0, y: 0, z: 0 }),
		].map((n) =>
			n.id === "color" ? { ...n, data: { ...n.data, types: { declare: "vec4f" } } } : n,
		),
		[
			["t0", "down", "f0", "condition"],
			["t1", "down", "f1", "condition"],
			["t2", "down", "f2", "condition"],
			["f0", "result", "color", "x"],
			["f1", "result", "color", "y"],
			["f2", "result", "color", "z"],
			["color", "value", "out", "color"],
		],
	);

/** Red is the south button, green the left stick's x, blue whether the gamepad is connected. */
const gamepad = () =>
	project(
		[
			node("out", "frag-output"),
			node("pad", "gamepad", { index: 0 }),
			node("split", "separate-vector"),
			flag("south"),
			flag("connected"),
			{
				...node("color", "declare", { w: 1, x: 0, y: 0, z: 0 }),
				data: { values: { w: 1, x: 0, y: 0, z: 0 }, types: { declare: "vec4f" } },
			},
		],
		[
			["pad", "south", "south", "condition"],
			["pad", "connected", "connected", "condition"],
			["pad", "left_stick", "split", "v"],
			["south", "result", "color", "x"],
			["split", "x", "color", "y"],
			["connected", "result", "color", "z"],
			["color", "value", "out", "color"],
		],
	);

/**
 * Records the centre pixel of every picture a 2D canvas takes by `drawImage` (what a WebGL 2
 * renderer presents with) when `window.__isTarget(canvas)` says it's the one watched, in
 * `window.__frames`; the listeners on the window a device needs, in `window.__listening`; the
 * moves of touches in `window.__moves`; and the stand-in for the browser's gamepads, in
 * `window.__pads`, with the number of times it is asked in `window.__polls`.
 */
const RECORD = `window.__frames = [];
window.__moves = 0;
window.__pads = [];
window.__polls = 0;
window.__isTarget = () => false;
navigator.getGamepads = () => { window.__polls += 1; return window.__pads; };
window.addEventListener("pointermove", (event) => { if (event.pointerType === "touch") window.__moves += 1; }, { capture: true });
const draw = CanvasRenderingContext2D.prototype.drawImage;
CanvasRenderingContext2D.prototype.drawImage = function (...args) {
	const result = draw.apply(this, args);
	const canvas = this.canvas;
	if (canvas.width > 0 && window.__isTarget(canvas)) {
		window.__frames.push([...this.getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data].slice(0, 3));
	}
	return result;
};
const DEVICE = /^(pointer|gamepad)/;
const listeners = new Set();
const add = EventTarget.prototype.addEventListener;
EventTarget.prototype.addEventListener = function (type, callback, options) {
	if (this === window && DEVICE.test(type)) listeners.add(type + ":" + String(callback));
	return add.call(this, type, callback, options);
};
const remove = EventTarget.prototype.removeEventListener;
EventTarget.prototype.removeEventListener = function (type, callback, options) {
	if (this === window && DEVICE.test(type)) listeners.delete(type + ":" + String(callback));
	return remove.call(this, type, callback, options);
};
window.__listening = () => listeners.size;
window.__pad = (held, axes, mapping = "standard") => {
	const buttons = Array.from({ length: 17 }, (_, i) => ({ pressed: held.includes(i), touched: false, value: held.includes(i) ? 1 : 0 }));
	return { connected: true, mapping, axes, buttons };
};`;

type Rgb = [number, number, number];

/** What a suite does on its page, whichever page that is. */
type Page = {
	view: Bun.WebView;
	/** The canvas' box in client pixels. */
	box: () => Promise<{ left: number; top: number; right: number; bottom: number }>;
};

const frames = (page: Page) => evaluateJson<Rgb[]>(page.view, `JSON.stringify(window.__frames)`);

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

/** A touch pointer event on the window, as a page script. */
function touch(type: string, id: number, x: number, y: number): string {
	return `window.dispatchEvent(new PointerEvent(${JSON.stringify(type)}, { pointerId: ${String(id)}, clientX: ${String(x)}, clientY: ${String(y)}, pressure: 0.5, isPrimary: ${String(id === 1)}, pointerType: "touch", bubbles: true, cancelable: true }))`;
}

/** The pictures presented after `script` ran, once `count` red presses have shown. */
async function presented(page: Page, script: string, count: number): Promise<Rgb[]> {
	const before = (await frames(page)).length;
	await page.view.evaluate(`(() => { ${script} })()`);
	const deadline = Date.now() + 10_000;
	while (Date.now() < deadline) {
		const seen = (await frames(page)).slice(before);
		if (presses(seen) >= count && seen.at(-1)?.[0] === 0) break;
		await Bun.sleep(50);
	}
	await page.view.evaluate(
		`new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(r))))`,
	);
	return (await frames(page)).slice(before);
}

/** How many times red goes up in `pictures`: each is a tap seen. */
function presses(pictures: readonly Rgb[]): number {
	let count = 0;
	let last = 0;
	for (const [r] of pictures) {
		if (r > 128 && last <= 128) count += 1;
		last = r;
	}
	return count;
}

function behaves(name: string, open: () => Promise<Page>) {
	describe(name, () => {
		let page: Page;
		beforeAll(async () => {
			page = await open();
		});

		test("several fingers are each their own, and a finger lifted while others stay frees its index for the next", async () => {
			const box = await page.box();
			const y = (box.top + box.bottom) / 2;
			const x = (n: number) => box.left + 20 + n * 10;
			const run = (script: string) => page.view.evaluate(script);
			await run(touch("pointerdown", 11, x(0), y));
			await untilShown(page, [255, 0, 0], "the first finger");
			await run(touch("pointerdown", 12, x(1), y));
			await untilShown(page, [255, 255, 0], "the second finger");
			await run(touch("pointerdown", 13, x(2), y));
			await untilShown(page, [255, 255, 255], "the third finger");
			// The middle one lifts; the others stay as they were.
			await run(touch("pointerup", 12, x(1), y));
			await untilShown(page, [255, 0, 255], "the second finger lifted");
			// A new finger takes the free index, not the end of the line.
			await run(touch("pointerdown", 14, x(3), y));
			await untilShown(page, [255, 255, 255], "a new finger in the freed place");
			await run(touch("pointerup", 11, x(0), y));
			await untilShown(page, [0, 255, 255], "the first finger lifted");
			await run(touch("pointerdown", 15, x(4), y));
			await untilShown(page, [255, 255, 255], "a new finger in the first place");
			for (const id of [13, 14, 15]) await run(touch("pointerup", id, x(0), y));
			await untilShown(page, [0, 0, 0], "every finger lifted");
		});

		test("a tap shorter than a frame is never missed, and two between frames are two", async () => {
			const box = await page.box();
			const x = (box.left + box.right) / 2;
			const y = (box.top + box.bottom) / 2;
			let id = 100;
			const tap = () => {
				id += 1;
				return `${touch("pointerdown", id, x, y)}; ${touch("pointerup", id, x, y)};`;
			};
			expect(presses(await presented(page, tap(), 1))).toBe(1);
			expect(presses(await presented(page, tap() + tap(), 2))).toBe(2);
			expect(
				presses(await presented(page, Array.from({ length: 10 }, tap).join(""), 10)),
			).toBe(10);
		});

		test("a finger that lands beside the canvas is the page's, even when it moves onto it", async () => {
			const box = await page.box();
			const y = (box.top + box.bottom) / 2;
			await page.view.evaluate(touch("pointerdown", 21, box.right + 30, y));
			await page.view.evaluate(touch("pointermove", 21, (box.left + box.right) / 2, y));
			await page.view.evaluate(
				`new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))`,
			);
			await untilShown(page, [0, 0, 0], "the finger the page's");
			await page.view.evaluate(touch("pointerup", 21, (box.left + box.right) / 2, y));
		});
	});
}

/** The editor, with a project loaded, at its preview. */
const PREVIEW = '[aria-label="Preview"] canvas';

let preview: Preview | undefined;
let editor: Bun.WebView;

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

const editorPage = (): Page => ({
	// Read when used: the page is opened after the suites are collected.
	get view() {
		return editor;
	},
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
});

afterAll(async () => {
	await preview?.stop();
	editor.close();
});

describe("in the editor's preview", () => {
	describe("touch", () => {
		beforeAll(async () => {
			await uploadProject(await fingers());
		});
		behaves("fingers", () => Promise.resolve(editorPage()));

		test("the preview keeps its own gestures: its canvas has no touch scrolling to give up", async () => {
			expect(
				await evaluateJson<string>(
					editor,
					`JSON.stringify(getComputedStyle(document.querySelector(${JSON.stringify(PREVIEW)}).parentElement).touchAction)`,
				),
			).toBe("none");
		});
	});

	describe("a gamepad", () => {
		const notice = () =>
			evaluateJson<string | null>(
				editor,
				`JSON.stringify(document.querySelector('[data-notice="live-input"]')?.textContent ?? null)`,
			);
		const page = editorPage();
		const pad = (held: number[], axes: number[], mapping?: string) =>
			editor.evaluate(
				`window.__pads = [window.__pad(${JSON.stringify(held)}, ${JSON.stringify(axes)}${mapping === undefined ? "" : `, ${JSON.stringify(mapping)}`})]`,
			);
		beforeAll(async () => {
			await uploadProject(await gamepad());
		});

		test("until a button is pressed the preview says so, and the project draws the defaults", async () => {
			await waitFor(
				editor,
				`document.querySelector('[data-notice="live-input"]')`,
				"the notice",
			);
			expect(await notice()).toContain("Press a button on the gamepad");
			await untilShown(page, [0, 0, 0], "the defaults");
		});

		test("a gamepad with the standard mapping is read each frame, with the dead zone applied", async () => {
			await pad([0], [0.55, 0, 0, 0]);
			await untilShown(
				page,
				[255, srgb(0.5), 255],
				"the south button, the stick past the dead zone",
			);
			await waitFor(
				editor,
				`!document.querySelector('[data-notice="live-input"]')`,
				"the notice gone",
			);
			await pad([], [0.05, 0, 0, 0]);
			await untilShown(page, [0, 0, 255], "the stick inside the dead zone");
			await pad([0], [-1, 0, 0, 0]);
			await untilShown(page, [255, 0, 255], "the stick the other way: no positive x");
		});

		test("a gamepad without the standard mapping counts as not connected", async () => {
			await pad([0], [1, 0, 0, 0], "");
			await untilShown(page, [0, 0, 0], "an unmapped gamepad");
			await waitFor(
				editor,
				`document.querySelector('[data-notice="live-input"]')`,
				"the notice again",
			);
			await pad([], [0, 0, 0, 0]);
			await untilShown(page, [0, 0, 255], "a mapped one");
		});

		test("playing, it looks once for each frame of the display and no more", async () => {
			// A project that doesn't change draws no new picture, so the display's frames are counted.
			const [polls, ticks] = await evaluateJson<[number, number]>(
				editor,
				`new Promise((resolve) => {
					const before = window.__polls;
					let ticks = 0;
					const end = performance.now() + 500;
					const tick = () => {
						ticks += 1;
						if (performance.now() < end) requestAnimationFrame(tick);
						else resolve(JSON.stringify([window.__polls - before, ticks]));
					};
					requestAnimationFrame(tick);
				})`,
			);
			expect(ticks).toBeGreaterThan(5);
			expect(polls).toBeLessThanOrEqual(ticks + 2);
		});

		test("paused, it looks at the display's rate and draws again when a value changed", async () => {
			const at = await settledCenterOf(editor, '[title^="Pause"]');
			await editor.click(at.x, at.y);
			try {
				await editor.evaluate(`new Promise((r) => setTimeout(r, 200))`);
				const count = (await frames(page)).length;
				await pad([0], [0, 0, 0, 0]);
				await untilShown(page, [255, 0, 255], "the button pressed while paused");
				// Held still, nothing draws.
				await editor.evaluate(`new Promise((r) => setTimeout(r, 300))`);
				const settled = (await frames(page)).length;
				await editor.evaluate(`new Promise((r) => setTimeout(r, 300))`);
				expect((await frames(page)).length).toBe(settled);
				expect(settled).toBeGreaterThan(count);
			} finally {
				const play = await settledCenterOf(editor, '[title^="Play"]');
				await editor.click(play.x, play.y);
			}
		});
	});
});

describe("in an exported component", () => {
	let dir: string;
	let server: Bun.Server<undefined>;
	let view: Bun.WebView;
	let origin = "";
	const problems: string[] = [];
	const elements = new Map<string, { script: string; bin: Uint8Array<ArrayBuffer> }>();

	beforeAll(async () => {
		dir = await mkdtemp(join(tmpdir(), "touch-"));
		const make = async (name: string, made: GraphProject, touch?: "scroll" | "draw") => {
			const built = await exportProjectElement(made, name, dir, ["webgl2"], touch);
			const file = built.files.get("project.bin");
			elements.set(name, {
				script: built.script,
				bin: file instanceof Uint8Array ? new Uint8Array(file) : new Uint8Array(),
			});
		};
		await make(TOUCH_TAG, await fingers());
		await make(`${TOUCH_TAG}-draw`, await fingers(), "draw");
		await make(PAD_TAG, await gamepad());
		await make(
			"plain-live",
			JSON.parse(
				await Bun.file(join(ROOT, "fixtures/gpu/smoke-uv/project.json")).text(),
			) as GraphProject,
		);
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
				const which = searchParams.get("which") ?? TOUCH_TAG;
				const attributes = searchParams.get("attributes") ?? "";
				const box = "position:absolute;left:100px;top:60px;width:200px;height:100px";
				return type(
					`<!doctype html><meta charset="utf-8"><script>${RECORD}\nwindow.__isTarget = (canvas) => canvas.getRootNode().host?.localName === ${JSON.stringify(which)};</script><body style="margin:0;height:3000px"><${which} renderer="webgl2" ${attributes} style="${box}"></${which}><script type="module" src="/${which}/element.js"></script>`,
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

	const open = async (which: string, attributes = "") => {
		await view.navigate(
			`${origin}/?which=${which}&attributes=${encodeURIComponent(attributes)}`,
		);
		try {
			await waitForPicture(view, `window.__frames.length > 0`, "the first picture");
		} catch (error) {
			throw new Error(`${String(error)}; console: ${problems.join(" | ")}`, { cause: error });
		}
		return which;
	};
	const pageOf = (tag: string): Page => ({
		view,
		box: () =>
			evaluateJson(
				view,
				`JSON.stringify(document.querySelector(${JSON.stringify(tag)}).getBoundingClientRect())`,
			),
	});
	const listening = () => evaluateJson<number>(view, `JSON.stringify(window.__listening())`);
	const element = (tag: string) => `document.querySelector(${JSON.stringify(tag)})`;
	const touchAction = (tag: string) =>
		evaluateJson<string>(
			view,
			`JSON.stringify(getComputedStyle(${element(tag)}.shadowRoot.querySelector("canvas")).touchAction)`,
		);

	test("a component without the nodes has no listener at all", async () => {
		await open("plain-live");
		expect(await listening()).toBe(0);
	});

	behaves("fingers on the component", async () => pageOf(await open(TOUCH_TAG)));

	test("it listens only while it plays, and removing it leaves no listener", async () => {
		const tag = await open(TOUCH_TAG);
		expect(await listening()).toBeGreaterThan(0);
		await view.evaluate(`${element(tag)}.pause()`);
		expect(await listening()).toBe(0);
		await view.evaluate(`${element(tag)}.play()`);
		expect(await listening()).toBeGreaterThan(0);
		await view.evaluate(`${element(tag)}.remove()`);
		expect(await listening()).toBe(0);
	});

	describe("scrolling", () => {
		/** A real finger, through the DevTools protocol: down, a vertical drag, and up. */
		async function swipe(tag: string, release: boolean) {
			await view.cdp("Emulation.setTouchEmulationEnabled", {
				enabled: true,
				maxTouchPoints: 5,
			});
			const box = await pageOf(tag).box();
			const x = (box.left + box.right) / 2;
			const y = (box.top + box.bottom) / 2;
			const send = (type: string, at: number | undefined) =>
				view.cdp("Input.dispatchTouchEvent", {
					type,
					touchPoints: at === undefined ? [] : [{ x, y: at, id: 1 }],
				});
			await send("touchStart", y);
			for (let step = 1; step <= 12; step++) {
				await send("touchMove", y - step * 12);
				await Bun.sleep(16);
			}
			if (release) await send("touchEnd", undefined);
		}
		const scrolled = () => evaluateJson<number>(view, `JSON.stringify(window.scrollY)`);

		test("by default the canvas leaves the page's scrolling alone, and a scroll ends the finger", async () => {
			const tag = await open(TOUCH_TAG);
			expect(await touchAction(tag)).toBe("auto");
			await swipe(tag, false);
			await waitFor(view, `window.scrollY > 20`, "the page scrolled");
			await untilShown(pageOf(tag), [0, 0, 0], "the finger cancelled by the scroll");
			await view.cdp("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
		});

		test("the attribute chooses: draw stops the page scrolling and the project gets every move", async () => {
			const tag = await open(TOUCH_TAG, 'touch="draw"');
			expect(await touchAction(tag)).toBe("none");
			await view.evaluate(`window.__moves = 0`);
			await swipe(tag, false);
			await untilShown(pageOf(tag), [255, 0, 0], "the finger still down after the drag");
			expect(await scrolled()).toBe(0);
			expect(
				await evaluateJson<number>(view, `JSON.stringify(window.__moves)`),
			).toBeGreaterThanOrEqual(10);
			await view.cdp("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
			// And back: the property changes it while the element draws.
			await view.evaluate(`${element(tag)}.touch = "scroll"`);
			expect(await touchAction(tag)).toBe("auto");
			await view.evaluate(`${element(tag)}.touch = undefined`);
			expect(
				await evaluateJson<string | null>(
					view,
					`JSON.stringify(${element(tag)}.getAttribute("touch"))`,
				),
			).toBeNull();
		});

		test("an export's choice is the element's default, and the attribute still overrides it", async () => {
			const tag = await open(`${TOUCH_TAG}-draw`);
			expect(await touchAction(tag)).toBe("none");
			await view.evaluate(`${element(tag)}.setAttribute("touch", "scroll")`);
			expect(await touchAction(tag)).toBe("auto");
			await view.evaluate(`${element(tag)}.removeAttribute("touch")`);
			expect(await touchAction(tag)).toBe("none");
		});
	});

	describe("a gamepad", () => {
		const pad = (held: number[], axes: number[]) =>
			view.evaluate(
				`window.__pads = [window.__pad(${JSON.stringify(held)}, ${JSON.stringify(axes)})]`,
			);

		test("is read while the component plays, and not at all while it is paused", async () => {
			const tag = await open(PAD_TAG);
			const page = pageOf(tag);
			await untilShown(page, [0, 0, 0], "the defaults");
			await pad([0], [0.55, 0, 0, 0]);
			await untilShown(page, [255, srgb(0.5), 255], "the gamepad");
			expect(await listening()).toBeGreaterThan(0);
			await view.evaluate(`${element(tag)}.pause()`);
			expect(await listening()).toBe(0);
			const polls = await evaluateJson<number>(view, `JSON.stringify(window.__polls)`);
			await pad([], [0, 0, 0, 0]);
			await view.evaluate(`new Promise((r) => setTimeout(r, 300))`);
			expect(await evaluateJson<number>(view, `JSON.stringify(window.__polls)`)).toBe(polls);
			expect((await shown(page))?.[0]).toBe(255);
			await view.evaluate(`${element(tag)}.play()`);
			await untilShown(page, [0, 0, 255], "the gamepad read again once playing");
			await view.evaluate(`${element(tag)}.remove()`);
			expect(await listening()).toBe(0);
		});
	});
});
