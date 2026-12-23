/**
 * Times editing in the real editor on generated graphs: the main-thread time a
 * pointer event takes (handlers, reactive updates, style and layout; not paint)
 * and the core commands it sends. Build the app first: `bun nx run web:build`,
 * then `bun run perf` in `apps/web`.
 */
import { GraphModel, packBundle } from "$core";

import { evaluateJson, openEditor, settleFrames, startPreview, waitFor } from "../ui-tests/harness";

const SIZES = [100, 500];
const MOVES = 30;
const ZOOMS = 8;
const COLUMNS = 10;
const SPACING = { x: 260, y: 300 };

type Point = { x: number; y: number };

/** The graph area's canvas, in the page. */
const FLOW = `document.querySelector(".svelte-flow__pane").closest(".svelte-flow")`;

/** Rows of `add` nodes, each feeding the next, a value starting each row. */
function generate(count: number): string {
	const model = new GraphModel(undefined, { sequentialIds: true });
	const ids: string[] = [];
	for (let i = 0; i < count; i++) {
		const column = i % COLUMNS;
		const row = Math.floor(i / COLUMNS);
		ids.push(
			model.apply({
				kind: "addNode",
				args: {
					nodeType: column === 0 ? "declare" : "add",
					position: { x: column * SPACING.x, y: row * SPACING.y },
				},
			}) as string,
		);
	}
	for (let i = 1; i < count; i++) {
		if (i % COLUMNS === 0) continue;
		model.apply({
			kind: "connect",
			args: {
				connection: {
					source: ids[i - 1] ?? "",
					sourceHandle: (i - 1) % COLUMNS === 0 ? "value" : "result",
					target: ids[i] ?? "",
					targetHandle: "operands",
				},
			},
		});
	}
	const json = model.getProjectJson();
	model.dispose();
	return Buffer.from(packBundle({ kind: "project", json, files: [] })).toString("base64");
}

/** Counts commands and queries by kind, and times what follows each marked event. */
const INSTRUMENT = `(() => {
	const perf = (window.__perf = { times: [], kinds: {}, until: undefined });
	const stringify = JSON.stringify;
	const channel = new MessageChannel();
	let started;
	channel.port1.onmessage = () => {
		document.body.offsetHeight;
		perf.times.push(performance.now() - started);
		started = undefined;
	};
	const start = () => {
		if (started !== undefined) return;
		started = performance.now();
		channel.port2.postMessage(0);
	};
	JSON.stringify = function (value, ...rest) {
		if (value && typeof value === "object" && typeof value.kind === "string") {
			perf.kinds[value.kind] = (perf.kinds[value.kind] ?? 0) + 1;
			if (value.kind === perf.until) start();
		}
		return stringify.call(this, value, ...rest);
	};
	window.addEventListener("pointermove", () => { if (!perf.until) start(); }, true);
})()`;

async function reset(view: Bun.WebView, until?: string): Promise<void> {
	await settleFrames(view);
	await view.evaluate(
		`Object.assign(window.__perf, { times: [], kinds: {}, until: ${until ? `"${until}"` : "undefined"} })`,
	);
}

async function report(view: Bun.WebView, what: string, events: number): Promise<void> {
	await settleFrames(view);
	const { times, kinds } = await evaluateJson<{
		times: number[];
		kinds: Record<string, number>;
	}>(view, "JSON.stringify(window.__perf)");
	const sorted = times.toSorted((a, b) => a - b);
	const at = (q: number) => (sorted[Math.floor(sorted.length * q)] ?? NaN).toFixed(1);
	const counts = Object.entries(kinds)
		// The preview's own, one per frame drawn.
		.filter(([kind]) => kind !== "frame")
		.toSorted(([, a], [, b]) => b - a)
		.map(([kind, n]) => `${kind} ${(n / events).toFixed(1)}`)
		.join(", ");
	console.log(`${what}: median ${at(0.5)} ms, p90 ${at(0.9)} ms | per event: ${counts}`);
}

function mouse(view: Bun.WebView, type: string, at: Point, buttons: number) {
	return view.cdp("Input.dispatchMouseEvent", {
		type,
		x: at.x,
		y: at.y,
		button: type === "mouseMoved" && buttons === 0 ? "none" : "left",
		buttons,
		clickCount: 1,
	});
}

/** A drag from `from` whose moves alone are measured. */
async function measuredDrag(view: Bun.WebView, what: string, from: Point): Promise<void> {
	await mouse(view, "mouseMoved", from, 0);
	await mouse(view, "mousePressed", from, 1);
	await mouse(view, "mouseMoved", { x: from.x + 6, y: from.y + 6 }, 1);
	await reset(view);
	for (let i = 1; i <= MOVES; i++) {
		await mouse(view, "mouseMoved", { x: from.x + 6 + i * 2, y: from.y + 6 + i }, 1);
		await settleFrames(view);
	}
	await report(view, what, MOVES);
	await mouse(view, "mouseReleased", { x: from.x + 6 + MOVES * 2, y: from.y + 6 + MOVES }, 0);
}

async function load(view: Bun.WebView, bundle: string, count: number): Promise<void> {
	await view.evaluate(`(() => {
		const click = HTMLInputElement.prototype.click;
		HTMLInputElement.prototype.click = function () {
			if (this.type !== "file") return click.call(this);
			HTMLInputElement.prototype.click = click;
			const bytes = Uint8Array.from(atob("${bundle}"), (c) => c.charCodeAt(0));
			const transfer = new DataTransfer();
			transfer.items.add(new File([bytes], "perf.wgnodes"));
			this.files = transfer.files;
			this.dispatchEvent(new Event("change"));
		};
	})()`);
	for (const [selector, text] of [
		['[role="menubar"] button', "File"],
		['[role="menuitem"]', "Upload"],
	]) {
		await waitFor(
			view,
			`(() => { const el = [...document.querySelectorAll('${selector ?? ""}')].find((e) => e.textContent.trim() === "${text ?? ""}"); if (!el) return false; el.setAttribute("data-perf", "${text ?? ""}"); return true; })()`,
			`the ${text ?? ""} item`,
		);
		await view.click(`[data-perf="${text ?? ""}"]`);
	}
	await waitFor(
		view,
		`document.querySelectorAll(".svelte-flow__node").length === ${String(count)}`,
		"the generated graph",
		60_000,
	);
	// The camera is fitted a frame after the nodes are measured.
	await Bun.sleep(1000);
}

/** Shift-drags a box around the first `count` nodes. */
async function boxSelect(view: Bun.WebView, count: number): Promise<void> {
	const box = await evaluateJson<{ from: Point; to: Point }>(
		view,
		`JSON.stringify((() => {
			const rects = [...document.querySelectorAll(".svelte-flow__node")].slice(0, ${String(count)}).map((n) => n.getBoundingClientRect());
			return {
				from: { x: Math.min(...rects.map((r) => r.left)) - 3, y: Math.min(...rects.map((r) => r.top)) - 3 },
				to: { x: Math.max(...rects.map((r) => r.right)) + 3, y: Math.max(...rects.map((r) => r.bottom)) + 3 },
			};
		})())`,
	);
	const shift = 8;
	const key = { key: "Shift", code: "ShiftLeft", windowsVirtualKeyCode: 16 };
	await view.cdp("Input.dispatchKeyEvent", { type: "keyDown", ...key, modifiers: shift });
	for (const [type, at, buttons] of [
		["mouseMoved", box.from, 0],
		["mousePressed", box.from, 1],
		["mouseMoved", box.to, 1],
		["mouseReleased", box.to, 0],
	] as const) {
		await view.cdp("Input.dispatchMouseEvent", {
			type,
			x: at.x,
			y: at.y,
			button: "left",
			buttons,
			clickCount: 1,
			modifiers: shift,
		});
		await settleFrames(view);
	}
	await view.cdp("Input.dispatchKeyEvent", { type: "keyUp", ...key });
}

/** A point on a node's header, clear of its controls, for the node at `index`. */
function headerOf(view: Bun.WebView, index: number): Promise<Point> {
	return evaluateJson<Point>(
		view,
		`JSON.stringify((() => {
			const r = document.querySelectorAll(".svelte-flow__node")[${String(index)}].getBoundingClientRect();
			return { x: r.left + 4, y: r.top + 4 };
		})())`,
	);
}

/** Zooms the graph to `scale` and pans its first node near the top left corner. */
async function lookAtFirstNode(view: Bun.WebView, scale: number): Promise<void> {
	const look = () =>
		evaluateJson<{
			scale: number;
			node: Point;
			corner: Point;
			centre: Point;
			empty: Point;
			far: Point;
		}>(
			view,
			`JSON.stringify((() => {
				const flow = ${FLOW};
				const pane = flow.getBoundingClientRect();
				const m = new DOMMatrix(getComputedStyle(flow.querySelector(".svelte-flow__viewport")).transform);
				const node = flow.querySelector(".svelte-flow__node").getBoundingClientRect();
				let empty;
				for (let y = pane.bottom - 20; y > pane.top && !empty; y -= 7)
					for (let x = pane.left + 60; x < pane.right && !empty; x += 7)
						if (document.elementFromPoint(x, y)?.classList.contains("svelte-flow__pane")) empty = { x, y };
				return {
					scale: m.a,
					node: { x: node.left, y: node.top },
					corner: { x: pane.left + 40, y: pane.top + 40 },
					centre: { x: pane.left + pane.width / 2, y: pane.top + pane.height / 2 },
					empty,
					far: { x: pane.width - 100, y: pane.height - 100 },
				};
			})())`,
		);
	for (let i = 0; i < 40; i++) {
		const { scale: now, centre } = await look();
		if (Math.abs(Math.log(now / scale)) < 0.2) break;
		await view.cdp("Input.dispatchMouseEvent", {
			type: "mouseWheel",
			...centre,
			deltaX: 0,
			deltaY: now < scale ? -60 : 60,
		});
		await Bun.sleep(100);
	}
	const clamp = (n: number, limit: number) => Math.max(-limit, Math.min(limit, n));
	for (let i = 0; i < 40; i++) {
		const { node, corner, empty, far } = await look();
		const by = {
			x: clamp(corner.x - node.x, far.x / 2),
			y: clamp(corner.y - node.y, far.y / 2),
		};
		if (Math.abs(by.x) < 5 && Math.abs(by.y) < 5) break;
		const to = { x: empty.x + by.x, y: empty.y + by.y };
		await mouse(view, "mouseMoved", empty, 0);
		await mouse(view, "mousePressed", empty, 1);
		await mouse(view, "mouseMoved", to, 1);
		await mouse(view, "mouseReleased", to, 0);
		await settleFrames(view);
	}
	await Bun.sleep(500);
}

async function measure(view: Bun.WebView, count: number): Promise<void> {
	await load(view, generate(count), count);
	await lookAtFirstNode(view, 0.25);
	await measuredDrag(view, `${String(count)} nodes, drag 1`, await headerOf(view, 11));

	await load(view, generate(count), count);
	await lookAtFirstNode(view, 0.25);
	await boxSelect(view, 50);
	await waitFor(
		view,
		`document.querySelectorAll(".svelte-flow__node.selected").length === 50`,
		"fifty nodes selected",
	);
	await measuredDrag(view, `${String(count)} nodes, drag 50`, await headerOf(view, 11));

	await load(view, generate(count), count);
	const flow = await evaluateJson<Point>(
		view,
		`JSON.stringify((() => { const r = ${FLOW}.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })())`,
	);
	await reset(view, "setAreaEditor");
	for (let i = 0; i < ZOOMS; i++) {
		await view.cdp("Input.dispatchMouseEvent", {
			type: "mouseWheel",
			x: flow.x,
			y: flow.y,
			deltaX: 0,
			deltaY: i % 2 ? 60 : -60,
		});
		await Bun.sleep(400);
	}
	await report(view, `${String(count)} nodes, end of a zoom`, ZOOMS);

	await lookAtFirstNode(view, 1);
	const input = await evaluateJson<Point>(
		view,
		`JSON.stringify((() => { const r = document.querySelector(".svelte-flow__node input[aria-label='Numeric value']").getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })())`,
	);
	await mouse(view, "mouseMoved", input, 0);
	await mouse(view, "mousePressed", input, 1);
	await Bun.sleep(200);
	await mouse(view, "mouseMoved", { x: input.x + 10, y: input.y }, 1);
	await reset(view);
	for (let i = 1; i <= MOVES; i++) {
		await mouse(view, "mouseMoved", { x: input.x + 10 + i * 4, y: input.y }, 1);
		await settleFrames(view);
	}
	await report(view, `${String(count)} nodes, slider scrub`, MOVES);
	await mouse(view, "mouseReleased", { x: input.x + 10 + MOVES * 4, y: input.y }, 0);
}

const [only] = process.argv.slice(2);
if (only === undefined) {
	// A process per size: a second page can't be opened in one, and the
	// graph area keeps input state from the drags before.
	for (const count of SIZES) {
		const child = Bun.spawn(
			[process.execPath, "--conditions=webgpu-nodes-source", import.meta.path, String(count)],
			{ stdio: ["ignore", "inherit", "inherit"] },
		);
		if ((await child.exited) !== 0) process.exit(1);
	}
} else {
	await using preview = await startPreview();
	const view = await openEditor(preview.origin);
	try {
		await view.evaluate(INSTRUMENT);
		await measure(view, Number(only));
	} finally {
		view.close();
	}
}
