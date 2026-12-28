/**
 * Flows that cross the Rust/TypeScript bridge, driven in a real browser.
 *
 * Run with `bun nx run web:ui-test`, which builds the app first. The browser
 * is the pinned Chrome for Testing in `chromium.ts`, unless `BUN_CHROME_PATH`
 * names another. The tests share one editor page and undo their edits, so the
 * graph is back to its saved state for the next test (see `openEditor`).
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import { packBundle } from "$core";

import {
	centerOf,
	countNodes,
	drag,
	evaluateJson,
	openEditor,
	pickBundle,
	type Preview,
	REPLACE_QUESTION_SHOWN,
	settledCenterOf,
	settleFrames,
	startPreview,
	stopWatchingLinks,
	takeConsoleErrors,
	takeLinkGaps,
	waitFor,
	waitForJson,
	waitForPicture,
	watchLinks,
} from "./harness";

// A browser start and the editor's first render take longer than Bun's 5 s default.
setDefaultTimeout(60_000);

const ADD_SEARCH = 'input[placeholder="Search nodes…"]';
/** The add menu's search when a link is dropped: its placeholder names the type the link needs. */
const LINK_SEARCH = 'input[placeholder^="Nodes producing a "]';
const BREADCRUMB_ROOT = 'nav[aria-label="breadcrumb"] li:first-child button';
const BREADCRUMB_ITEMS = 'nav[aria-label="breadcrumb"] li';
const EXIT_GROUP = 'button[title="Exit group (Esc)"]';
const GROUP = ".svelte-flow__node-node-group";
const ENTER_GROUP = `${GROUP} button[title='Enter node group']`;
const SIN = ".svelte-flow__node-sin";
const CLIP = ".svelte-flow__node-display-gamut-clip";
const DECLARE = ".svelte-flow__node-declare";
const EDGE = ".svelte-flow__edge";
const NODE = ".svelte-flow__node";

/**
 * The links drawn whose endpoints are missing. A link's label names its source
 * and target nodes, and each node must be drawn with the handle the link leaves
 * or enters by.
 */
const DANGLING_LINKS = `JSON.stringify((() => {
	const problems = [];
	for (const edge of document.querySelectorAll(${JSON.stringify(EDGE)})) {
		const match = /^Edge from (\\S+) to (\\S+)$/.exec(edge.getAttribute("aria-label") ?? "");
		if (!match) {
			problems.push("link " + edge.dataset.id + " has no endpoints in its label");
			continue;
		}
		const [, source, target] = match;
		const from = document.querySelector('.svelte-flow__node[data-id="' + source + '"]');
		const to = document.querySelector('.svelte-flow__node[data-id="' + target + '"]');
		if (!from) problems.push("link " + edge.dataset.id + " leaves node " + source + ", which isn't drawn");
		if (!to) problems.push("link " + edge.dataset.id + " enters node " + target + ", which isn't drawn");
		if (from && !from.querySelector(".svelte-flow__handle.source"))
			problems.push("link " + edge.dataset.id + " leaves node " + source + " with no output handle");
		if (to && !to.querySelector(".svelte-flow__handle.target"))
			problems.push("link " + edge.dataset.id + " enters node " + target + " with no input handle");
	}
	return problems;
})())`;

/**
 * The drawn boxes that overlap: two nodes, or a frame's box against a node or
 * frame that isn't in it. A frame is no overlap with what it holds, nor with the
 * frames it's in; `data-frame` names the frame a node is in, `data-id` a frame's box.
 */
const DRAWN_OVERLAPS = `JSON.stringify((() => {
	const boxOf = (el) => {
		const r = el.getBoundingClientRect();
		return { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
	};
	const items = [];
	for (const node of document.querySelectorAll(${JSON.stringify(NODE)})) {
		const inside = node.querySelector("[data-frame]");
		items.push({ id: node.dataset.id ?? "?", box: boxOf(node), frame: inside?.dataset.frame ?? null });
	}
	const parentOf = new Map(items.map((item) => [item.id, item.frame]));
	const holders = (id) => {
		const found = [];
		for (let up = parentOf.get(id) ?? null; up !== null && !found.includes(up); up = parentOf.get(up) ?? null) {
			found.push(up);
		}
		return found;
	};
	for (const frame of document.querySelectorAll(".frame-backdrop[data-id]")) {
		items.push({ id: frame.dataset.id, box: boxOf(frame), frame: null, backdrop: true });
	}
	const related = (a, b) => a.id === b.id || holders(a.id).includes(b.id) || holders(b.id).includes(a.id);
	const found = [];
	for (let i = 0; i < items.length; i++) {
		for (let j = i + 1; j < items.length; j++) {
			const a = items[i];
			const b = items[j];
			const apart =
				a.box.right <= b.box.left || b.box.right <= a.box.left || a.box.bottom <= b.box.top || b.box.bottom <= a.box.top;
			if (!apart && !related(a, b)) found.push(a.id + (a.backdrop ? " (frame)" : "") + " and " + b.id + (b.backdrop ? " (frame)" : ""));
		}
	}
	return found;
})())`;

/** The nodes and links drawn in the view the editor shows now. */
type Drawn = { nodes: number; edges: number };

let preview: Preview | undefined;
let view: Bun.WebView;
/** What the root drew when the editor opened. */
let loaded: Drawn;

beforeAll(async () => {
	preview = await startPreview();
	view = await openEditor(preview.origin);
	loaded = await drawn();
});

// The server stops first, so a failure closing the view can't leave it running.
afterAll(async () => {
	await preview?.stop();
	view.close();
});

/** Discards the errors earlier tests left behind. */
async function startTest() {
	await takeConsoleErrors(view);
}

async function expectNoErrors() {
	expect(await takeConsoleErrors(view)).toEqual([]);
}

/** The platform's shortcut key, which also adds to a selection. */
const SHORTCUT = process.platform === "darwin" ? "Meta" : "Control";

/** Undo with the canvas focused, since the editor ignores undo while a control has focus. */
async function undo() {
	await view.click(".svelte-flow__pane");
	await view.press("z", { modifiers: ["Meta"] });
}

async function redo() {
	await view.click(".svelte-flow__pane");
	await view.press("z", { modifiers: ["Meta", "Shift"] });
}

/** Selects a node by clicking its left edge, clear of the header controls and the buttons. */
async function selectNode(selector: string) {
	const at = await settledCenterOf(view, selector, { left: 3 });
	await view.click(at.x, at.y);
	await waitFor(
		view,
		`document.querySelector(${JSON.stringify(selector)}).classList.contains("selected")`,
		"the node selected",
	);
}

/**
 * Opens the add menu over the canvas, searches, and picks the first result.
 * Returns how many such nodes there were before, since the scene has some.
 */
async function addNode(search: string, selector: string): Promise<number> {
	const before = await countNodes(view, selector);
	await view.click(".svelte-flow__pane");
	await view.press("A", { modifiers: ["Shift"] });
	await view.click(ADD_SEARCH);
	await view.type(search);
	await view.press("Enter");
	await waitFor(
		view,
		`document.querySelectorAll(${JSON.stringify(selector)}).length === ${String(before + 1)}`,
		`a new ${search} node`,
	);
	return before;
}

/**
 * Adds a sin node and drags a link from the Speed value into it. Returns the
 * counts from before the link, and the new node's id.
 */
async function connectNewSin(): Promise<{ sins: number; edges: number; added: string }> {
	const ids = `JSON.stringify([...document.querySelectorAll(${JSON.stringify(SIN)})].map((n) => n.dataset.id))`;
	const existing = new Set(await evaluateJson<string[]>(view, ids));
	const sins = await addNode("sin", SIN);
	const added = (await evaluateJson<string[]>(view, ids)).find((id) => !existing.has(id));
	if (added === undefined) throw new Error("the added sin node has no id");
	const edges = await countNodes(view, EDGE);

	const speed = await view.evaluate(
		`[...document.querySelectorAll(".svelte-flow__node-declare")].find((n) => n.textContent.includes("Speed"))?.dataset.id ?? null`,
	);
	expect(speed).not.toBeNull();
	const from = await centerOf(
		view,
		`.svelte-flow__node[data-id="${String(speed)}"] .svelte-flow__handle.source`,
	);
	const to = await centerOf(
		view,
		`.svelte-flow__node[data-id="${added}"] .svelte-flow__handle.target`,
	);
	await drag(view, from, to);
	await waitFor(
		view,
		`document.querySelectorAll(${JSON.stringify(EDGE)}).length === ${String(edges + 1)}`,
		"the new link",
	);
	return { sins, edges, added };
}

/** Adds a standard-library group from the add menu and returns its node id. */
async function addLibraryGroup(search: string): Promise<string> {
	const ids = `JSON.stringify([...document.querySelectorAll(${JSON.stringify(GROUP)})].map((n) => n.dataset.id))`;
	const existing = new Set(await evaluateJson<string[]>(view, ids));
	await addNode(search, GROUP);
	// The menu closes with an animation that can cover the new node's edge, where a selecting click lands.
	await waitFor(
		view,
		`!document.querySelector(${JSON.stringify(ADD_SEARCH)})`,
		"the add menu closed",
	);
	const added = (await evaluateJson<string[]>(view, ids)).find((id) => !existing.has(id));
	if (added === undefined) throw new Error("the added group has no id");
	return added;
}

async function enterGroupWithButton(group = ENTER_GROUP) {
	await view.click(group);
	await waitFor(view, `document.querySelector(${JSON.stringify(EXIT_GROUP)})`, "the group view");
}

async function enterGroupWithEnter(selector = GROUP) {
	await selectNode(selector);
	await view.press("Enter");
	await waitFor(view, `document.querySelector(${JSON.stringify(EXIT_GROUP)})`, "the group view");
}

async function leaveByBreadcrumb() {
	await view.click(BREADCRUMB_ROOT);
	await waitForDepth(0);
}

/** Leaves the innermost group with the exit button, down to `depthAfter` groups entered. */
async function leaveByExitButton(depthAfter = 0) {
	await view.click(EXIT_GROUP);
	await waitForDepth(depthAfter);
}

async function leaveByEscape(depthAfter = 0) {
	await view.click(".svelte-flow__pane");
	await view.press("Escape");
	await waitForDepth(depthAfter);
}

/** Waits until the breadcrumb shows `depth` groups entered, below the root. */
async function waitForDepth(depth: number) {
	await waitFor(
		view,
		`document.querySelectorAll(${JSON.stringify(BREADCRUMB_ITEMS)}).length === ${String(1 + 2 * depth)}`,
		`${String(depth)} groups entered`,
	);
}

async function drawn(): Promise<Drawn> {
	return evaluateJson<Drawn>(
		view,
		`JSON.stringify({ nodes: document.querySelectorAll(${JSON.stringify(NODE)}).length, edges: document.querySelectorAll(${JSON.stringify(EDGE)}).length })`,
	);
}

/**
 * What the view draws once it has stopped changing for 300 ms: a view just entered
 * draws its links only after SvelteFlow has measured the nodes.
 */
async function settledDrawn(): Promise<Drawn> {
	return evaluateJson<Drawn>(
		view,
		`new Promise((resolve) => {
			const count = () => document.querySelectorAll(${JSON.stringify(NODE)}).length + "," + document.querySelectorAll(${JSON.stringify(EDGE)}).length;
			let last = count();
			let since = performance.now();
			const check = () => {
				const now = count();
				if (now !== last) { last = now; since = performance.now(); }
				if (performance.now() - since > 300) {
					const [nodes, edges] = now.split(",").map(Number);
					resolve(JSON.stringify({ nodes, edges }));
				} else requestAnimationFrame(check);
			};
			check();
		})`,
	);
}

/**
 * Waits for the view to draw `expected` and for no link to be left dangling.
 * On a timeout the assertion reports what was drawn instead.
 */
async function expectDrawn(expected: Drawn, what: string) {
	try {
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(NODE)}).length === ${String(expected.nodes)} && document.querySelectorAll(${JSON.stringify(EDGE)}).length === ${String(expected.edges)}`,
			`${what} to draw ${String(expected.nodes)} nodes and ${String(expected.edges)} links`,
			5_000,
		);
	} catch {
		await settleFrames(view);
	}
	expect({ what, ...(await drawn()) }).toEqual({ what, ...expected });
	expect(await evaluateJson<string[]>(view, DANGLING_LINKS)).toEqual([]);
}

describe("editor bridge flows", () => {
	test("loads the project and renders its nodes", async () => {
		await startTest();
		expect(await countNodes(view, ".svelte-flow__node-layout-frame")).toBeGreaterThan(0);
		expect(await countNodes(view, ".svelte-flow__node-declare")).toBeGreaterThan(0);
		await expectNoErrors();
	});

	test("draws every link at load with both endpoint nodes and their handles", async () => {
		await startTest();
		expect(loaded.edges).toBeGreaterThan(0);
		expect(await evaluateJson<string[]>(view, DANGLING_LINKS)).toEqual([]);
		await expectNoErrors();
	});

	test("adds a node from the add menu after searching for it", async () => {
		await startTest();
		const sins = await addNode("sin", SIN);
		await expectNoErrors();
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins)}`,
			"the undo",
		);
	});

	test("undoes and redoes a node addition", async () => {
		await startTest();
		const sins = await addNode("sin", SIN);
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins)}`,
			"the undo",
		);
		await redo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins + 1)}`,
			"the redo",
		);
		await expectNoErrors();
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins)}`,
			"the final undo",
		);
	});

	test("connects two nodes by dragging from an output to an input", async () => {
		await startTest();
		const { sins, edges } = await connectNewSin();
		await expectNoErrors();

		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(EDGE)}).length === ${String(edges)}`,
			"the link undone",
		);
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins)}`,
			"the node undone",
		);
	});

	test("a link dropped on empty canvas from a vec3f input adds the picked Declare, linked, and one undo removes both", async () => {
		await startTest();
		let clips = 0;
		try {
			clips = await addNode("Clip to Display", CLIP);
			const clip = await view.evaluate(
				`[...document.querySelectorAll(${JSON.stringify(CLIP)})].at(-1)?.dataset.id ?? null`,
			);
			expect(clip).not.toBeNull();
			const declaresBefore = await evaluateJson<string[]>(
				view,
				`JSON.stringify([...document.querySelectorAll(${JSON.stringify(DECLARE)})].map((n) => n.dataset.id))`,
			);
			const edges = await countNodes(view, EDGE);

			// The clip's only input is vec3f, so a link dragged from it is fed by a vec3f node.
			const from = await centerOf(
				view,
				`.svelte-flow__node[data-id="${String(clip)}"] .svelte-flow__handle.target`,
			);
			const to = await evaluateJson<{ x: number; y: number }>(
				view,
				`JSON.stringify((() => {
					const pane = document.querySelector(".svelte-flow__pane").getBoundingClientRect();
					for (let y = pane.top + 40; y < pane.bottom - 40; y += 40)
						for (let x = pane.left + 40; x < pane.right - 40; x += 40) {
							const hit = document.elementFromPoint(x, y);
							if (hit?.closest(".svelte-flow") && !hit.closest(".svelte-flow__node, .svelte-flow__edge, .svelte-flow__panel, .svelte-flow__controls, .svelte-flow__minimap"))
								return { x, y };
						}
					throw new Error("no empty point on the canvas");
				})())`,
			);
			await drag(view, from, to);
			// The menu for a link names what the link needs: "Nodes producing a vec3f…".
			await waitFor(
				view,
				`!!document.querySelector(${JSON.stringify(LINK_SEARCH)})`,
				"the add menu for the link",
			);

			await view.click(LINK_SEARCH);
			await view.type("Declare vec3f");
			await view.press("Enter");
			await waitFor(
				view,
				`document.querySelectorAll(${JSON.stringify(EDGE)}).length === ${String(edges + 1)}`,
				"the new link",
			);
			const added = await evaluateJson<string[]>(
				view,
				`JSON.stringify([...document.querySelectorAll(${JSON.stringify(DECLARE)})].map((n) => n.dataset.id).filter((id) => !${JSON.stringify(declaresBefore)}.includes(id)))`,
			);
			expect(added.length).toBe(1);
			const labels = await evaluateJson<string[]>(
				view,
				`JSON.stringify([...document.querySelectorAll(${JSON.stringify(EDGE)})].map((e) => e.getAttribute("aria-label") ?? ""))`,
			);
			expect(labels).toContain(`Edge from ${String(added[0])} to ${String(clip)}`);
			await expectNoErrors();

			await undo();
			await waitFor(
				view,
				`document.querySelectorAll(${JSON.stringify(DECLARE)}).length === ${String(declaresBefore.length)} && document.querySelectorAll(${JSON.stringify(EDGE)}).length === ${String(edges)}`,
				"the Declare and its link undone together",
			);
		} finally {
			// Whatever step failed, the page is left as the tests before this one found it.
			await view.press("Escape");
			for (let undone = 0; undone < 2; undone++) {
				if ((await countNodes(view, CLIP)) === clips) break;
				await undo();
			}
		}
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(CLIP)}).length === ${String(clips)}`,
			"the clip node undone",
		);
	});

	test("undoes and redoes a link, drawing it and removing it each time", async () => {
		await startTest();
		const { sins } = await connectNewSin();
		const linked = await drawn();

		await undo();
		await expectDrawn({ nodes: linked.nodes, edges: linked.edges - 1 }, "the link undone");

		await redo();
		await expectDrawn(linked, "the link redone");
		await expectNoErrors();

		await undo();
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins)}`,
			"the node undone",
		);
	});

	test("deletes a node with its links and brings both back on undo", async () => {
		await startTest();
		const { sins, added } = await connectNewSin();
		const linked = await drawn();

		await selectNode(`${NODE}[data-id="${added}"]`);
		await view.press("Delete");
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins)}`,
			"the node deleted",
		);
		await expectDrawn(
			{ nodes: linked.nodes - 1, edges: linked.edges - 1 },
			"the node deleted with its link",
		);

		await undo();
		await expectDrawn(linked, "the node and its link restored");
		await expectNoErrors();

		await undo();
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins)}`,
			"the node undone",
		);
	});

	test("editing a value updates the preview without errors", async () => {
		await startTest();
		await view.evaluate(
			`[...document.querySelectorAll(".svelte-flow__node-declare")].find((n) => n.textContent.includes("Speed"))?.querySelector("input[aria-label='Numeric value']")?.setAttribute("data-ui-speed", "")`,
		);
		await waitFor(view, `document.querySelector("[data-ui-speed]")`, "the Speed value");
		const original = await view.evaluate(`document.querySelector("[data-ui-speed]").value`);

		await view.click("[data-ui-speed]");
		// Key events from the DevTools protocol don't run editing commands like Cmd+A.
		await view.evaluate(`document.querySelector("[data-ui-speed]").select()`);
		await view.type("2");
		await view.press("Tab");
		await waitFor(
			view,
			`document.querySelector("[data-ui-speed]").value === "2.000"`,
			"the edited value",
		);
		await settleFrames(view);
		await expectNoErrors();

		await undo();
		await waitFor(
			view,
			`document.querySelector("[data-ui-speed]").value === ${JSON.stringify(original)}`,
			"the value restored",
		);
	});
});

/**
 * Leaving a group redraws its parent's nodes, which SvelteFlow measures again:
 * every link must be drawn once their handles are, however the group is left.
 */
describe("group navigation", () => {
	test("leaving a group by the breadcrumb draws the root's links again", async () => {
		await startTest();
		await enterGroupWithButton();
		await leaveByBreadcrumb();
		await expectDrawn(loaded, "the root after leaving by the breadcrumb");
		await expectNoErrors();
	});

	test("leaving a group by its exit button draws the root's links again", async () => {
		await startTest();
		await enterGroupWithButton();
		await leaveByExitButton();
		await expectDrawn(loaded, "the root after leaving by the exit button");
		await expectNoErrors();
	});

	test("leaving a group with Escape draws the root's links again", async () => {
		await startTest();
		await enterGroupWithButton();
		await leaveByEscape();
		await expectDrawn(loaded, "the root after leaving with Escape");
		await expectNoErrors();
	});

	test("leaving a group entered with Enter draws the root's links again", async () => {
		await startTest();
		await enterGroupWithEnter();
		await leaveByBreadcrumb();
		await expectDrawn(loaded, "the root after leaving a group entered with Enter");
		await expectNoErrors();
	});

	test("leaving two nested groups, one level at a time, draws the root's links again", async () => {
		await startTest();
		await enterGroupWithButton();
		const outer = await settledDrawn();
		await enterGroupWithButton();
		await waitForDepth(2);
		await leaveByExitButton(1);
		await expectDrawn(outer, "the outer group after leaving the inner one");
		await leaveByBreadcrumb();
		await expectDrawn(loaded, "the root after leaving both groups");
		await expectNoErrors();
	});
});

/**
 * A group added from the standard library has no definition in the saved
 * project, so entering it must still show the library's contents.
 */
describe("library groups", () => {
	async function expectLibraryContents(root: Drawn) {
		await waitFor(
			view,
			`document.querySelector(".svelte-flow__node-group-input") && document.querySelector(".svelte-flow__node-group-output")`,
			"the group's input and output nodes",
		);
		const breadcrumb = await view.evaluate(
			`document.querySelector('nav[aria-label="breadcrumb"]')?.textContent ?? ""`,
		);
		expect(String(breadcrumb)).toContain("Aspect UV");
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(EDGE)}).length > 0`,
			"the group's links",
		);
		const inside = await drawn();
		expect(inside.nodes).not.toBe(root.nodes);
		expect(await evaluateJson<string[]>(view, DANGLING_LINKS)).toEqual([]);
	}

	async function addLeaveAndUndo(enter: (group: string) => Promise<void>) {
		await startTest();
		const root = await drawn();
		const group = await addLibraryGroup("Aspect UV");
		await enter(group);
		await waitForDepth(1);
		await expectLibraryContents(root);
		await expectNoErrors();

		await leaveByBreadcrumb();
		await expectDrawn(
			{ nodes: root.nodes + 1, edges: root.edges },
			"the root after leaving the added group",
		);
		await expectNoErrors();

		await undo();
		await expectDrawn(root, "the root after undoing the added group");
	}

	test("entering an added library group with its enter button shows its contents", async () => {
		await addLeaveAndUndo((group) =>
			enterGroupWithButton(`${NODE}[data-id="${group}"] button[title='Enter node group']`),
		);
	});

	test("entering an added library group with Enter shows its contents", async () => {
		await addLeaveAndUndo((group) => enterGroupWithEnter(`${NODE}[data-id="${group}"]`));
	});

	test("laying out an entered library group draws no two nodes or frames on top of each other", async () => {
		await startTest();
		const root = await drawn();
		const group = await addLibraryGroup("Aspect UV");
		await enterGroupWithButton(`${NODE}[data-id="${group}"] button[title='Enter node group']`);
		await waitForDepth(1);
		try {
			await settledDrawn();
			await openMenuWith(view, '[role="menubar"] button', "Edit", "Layout document");
			await clickText(view, '[role="menuitem"]', "Layout document");
			await settleFrames(view);
			const after = await settledDrawn();
			expect(after.nodes).toBeGreaterThan(0);
			expect(await evaluateJson<string[]>(view, DRAWN_OVERLAPS)).toEqual([]);
			expect(await evaluateJson<string[]>(view, DANGLING_LINKS)).toEqual([]);
		} finally {
			// Left inside the group, a failure would fail every test after this one.
			await leaveByBreadcrumb();
			await waitForDepth(0);
			await undo();
		}
		expect((await drawn()).nodes).toBe(root.nodes);
	});
});

/** File → Upload with the bundle `base64`, up to the picked file: whether the editor asks first. */
function pickOver(target: Bun.WebView, base64: string): Promise<boolean> {
	return pickBundle(target, base64, async () => {
		await openMenuWith(target, '[role="menubar"] button', "File", "Upload");
		await clickText(target, '[role="menuitem"]', "Upload");
	});
}

/**
 * File → Upload with the bundle `base64`. A project with unsaved changes asks
 * first, and these callers mean to replace it, so they answer Replace.
 */
async function uploadBundle(target: Bun.WebView, base64: string) {
	if (await pickOver(target, base64)) {
		await clickText(target, '[role="alertdialog"] button', "Replace");
	}
	// The menu and the question close with an animation, in which their backdrop still takes clicks.
	await waitFor(
		target,
		`!document.querySelector('[role="menu"], [role="alertdialog"], [role="menubar"] [aria-expanded="true"]')`,
		"the menu and the question closed",
	);
}

/** File → Save's bundle, as base64. */
async function saveBundle(): Promise<string> {
	const { name, base64 } = await catchZipDownload(view, async () => {
		await openMenuWith(view, '[role="menubar"] button', "File", "Save");
		await clickText(view, '[role="menuitem"]', "Save");
	});
	expect(name).toBe("webGpuNodesProject.wgnodes");
	return base64;
}

/**
 * Opens the menu at the first of `selector` whose text starts with `text`, once
 * it has stopped moving, and checks that it shows `item`: one click, so a lost
 * click fails the test instead of being retried.
 */
async function openMenuWith(view: Bun.WebView, selector: string, text: string, item: string) {
	const at = await settledCenterOf(view, selector, { text });
	await view.click(at.x, at.y);
	await waitFor(
		view,
		`[...document.querySelectorAll('[role="menuitem"]')].some((e) => (e.textContent ?? "").trim().startsWith(${JSON.stringify(item)}))`,
		`"${item}" in the menu`,
		5_000,
	);
	// SvelteFlow drops a click that comes in the same instant as the end of a press on a
	// node, when the press ends over something else, here the menu that opened.
	await settleFrames(view);
}

/**
 * Activates the menu item starting with `text`, in the page task that finds it.
 * A menu takes the focus for itself more than once while it opens, so a key
 * press or a click sent afterwards can reach another item, or none.
 */
async function chooseMenuItem(view: Bun.WebView, text: string, timeoutMs?: number) {
	await waitFor(
		view,
		`((item) => (item?.click(), item))([...document.querySelectorAll('[role="menuitem"]')].find((e) => (e.textContent ?? "").trim().startsWith(${JSON.stringify(text)})))`,
		`"${text}" in the menu`,
		timeoutMs,
	);
}

/**
 * Clicks the first element of `selector` whose text starts with `text`, once
 * it's drawn: menus mount after the click that opens them. The element is
 * read in the page task that finds it, since a re-render can remove it
 * straight after.
 */
async function clickText(view: Bun.WebView, selector: string, text: string) {
	const rect = await waitForJson<{ left: number; top: number; width: number; height: number }>(
		view,
		`(() => {
			const el = [...document.querySelectorAll(${JSON.stringify(selector)})].find((e) =>
				(e.textContent ?? "").trim().startsWith(${JSON.stringify(text)}));
			return el?.getBoundingClientRect();
		})()`,
		`"${text}" in ${selector}`,
	);
	await view.click(rect.left + rect.width / 2, rect.top + rect.height / 2);
}

describe("rendering on WebGL 2", () => {
	const PREVIEW_CANVAS = '[aria-label="Preview"] canvas';
	const CUSTOM_NODE = ".svelte-flow__node-custom-wgsl";
	const REPORT = "This project can't run on WebGL 2";

	let webgl: Bun.WebView;

	beforeAll(async () => {
		webgl = await openEditor(preview?.origin ?? "", { renderer: "webgl2" });
	});

	afterAll(() => {
		webgl.close();
	});

	test("draws the preview into a 2D canvas when WebGL 2 is the renderer chosen", async () => {
		await waitFor(
			webgl,
			`(() => {
				const canvas = document.querySelector(${JSON.stringify(PREVIEW_CANVAS)});
				// Sizing the canvas is what configures it, so the 2D context is only read once it's sized.
				if (!canvas || !canvas.hasAttribute("width")) return false;
				const { data } = canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height);
				for (let i = 3; i < data.length; i += 4) if (data[i] !== 0) return true;
				return false;
			})()`,
			"a frame drawn with WebGL 2",
		);
		expect(await takeConsoleErrors(webgl)).toEqual([]);
	});

	test("shows the report, naming the node, for a project WebGL 2 can't run", async () => {
		await takeConsoleErrors(webgl);
		await webgl.click(".svelte-flow__pane");
		await webgl.press("A", { modifiers: ["Shift"] });
		await webgl.click(ADD_SEARCH);
		await webgl.type("Custom WGSL");
		await webgl.press("Enter");
		await waitFor(
			webgl,
			`document.querySelectorAll(${JSON.stringify(CUSTOM_NODE)}).length === 1`,
			"a Custom WGSL node",
		);
		// The add menu can stay open after its node is added; a click on the Edit menu would only close it.
		await webgl.press("Escape");
		// Its closing animation still covers the graph, and catches clicks, until it ends.
		await waitFor(
			webgl,
			`!document.querySelector(${JSON.stringify(ADD_SEARCH)})`,
			"the add menu to close",
		);

		const code = "color = vec4f(dpdxFine(0.5), 0.0, 0.0, 1.0);";
		// Set the value and fire the input event the widget listens to: select-all doesn't reach the textarea here.
		const CODE = `${CUSTOM_NODE} textarea[aria-label="WGSL code"]`;
		await webgl.evaluate(`(() => {
			const area = document.querySelector(${JSON.stringify(CODE)});
			area.value = ${JSON.stringify(code)};
			area.dispatchEvent(new Event("input", { bubbles: true }));
		})()`);

		const rect = await evaluateJson<{ left: number; top: number; height: number }>(
			webgl,
			`JSON.stringify(document.querySelector(${JSON.stringify(CUSTOM_NODE)}).getBoundingClientRect())`,
		);
		await webgl.click(rect.left + 3, rect.top + rect.height / 2);
		await openMenuWith(webgl, '[role="menubar"] button', "Edit", "Preview selected node");
		await clickText(webgl, '[role="menuitem"]', "Preview selected node");

		await waitFor(
			webgl,
			`document.querySelector('[aria-label="Preview"]')?.textContent?.includes(${JSON.stringify(REPORT)}) === true`,
			"the WebGL 2 report",
		);
		const report = await evaluateJson<string>(
			webgl,
			`JSON.stringify(document.querySelector('[aria-label="Preview"]').textContent)`,
		);
		expect(report).toContain("Custom WGSL calls");
		expect(report).toContain("Custom WGSL");
		expect(await takeConsoleErrors(webgl)).toEqual([]);
	});
});

/**
 * A project input added at the root, wired to the output, sets the preview:
 * the output's colour is read from the 2D canvas the WebGL 2 renderer draws.
 */
describe("project inputs", () => {
	const PREVIEW_CANVAS = '[aria-label="Preview"] canvas';
	const GROUP_INPUT = ".svelte-flow__node-group-input";
	const FRAG_OUTPUT = ".svelte-flow__node-frag-output";
	const SHEET_NUMBER = "[role='dialog'] input[aria-label='Numeric value']";
	/** The preview's centre pixel, as the 2D canvas holds it. */
	const CENTRE_PIXEL = `(() => {
		const canvas = document.querySelector(${JSON.stringify(PREVIEW_CANVAS)});
		const { data } = canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
		return [...data].join(",");
	})()`;

	let inputs: Bun.WebView;

	beforeAll(async () => {
		inputs = await openEditor(preview?.origin ?? "", { renderer: "webgl2" });
	});

	afterAll(() => {
		inputs.close();
	});

	test("a root input wired to the output sets the preview's colour", async () => {
		await takeConsoleErrors(inputs);
		await inputs.click(".svelte-flow__pane");
		await inputs.press("A", { modifiers: ["Shift"] });
		await inputs.click(ADD_SEARCH);
		await inputs.type("Group Input");
		await inputs.press("Enter");
		await waitFor(
			inputs,
			`document.querySelectorAll(${JSON.stringify(GROUP_INPUT)}).length === 1`,
			"a Group Input node",
		);

		// The root takes its first input from the node's "+" socket, as a group's does.
		await openMenuWith(inputs, `${GROUP_INPUT} button`, "+", "Float");
		await chooseMenuItem(inputs, "Float");
		await chooseMenuItem(inputs, "vec4f");
		await waitFor(
			inputs,
			`document.querySelectorAll(${JSON.stringify(`${GROUP_INPUT} .svelte-flow__handle.source`)}).length === 1`,
			"the new input's socket",
		);

		const from = await centerOf(inputs, `${GROUP_INPUT} .svelte-flow__handle.source`);
		const to = await centerOf(inputs, `${FRAG_OUTPUT} .svelte-flow__handle.target`);
		await drag(inputs, from, to);
		await waitFor(
			inputs,
			`document.querySelectorAll(${JSON.stringify(EDGE)}).length > 0`,
			"the link to the output",
		);
		await settleFrames(inputs);
		const before = await evaluateJson<string>(inputs, `JSON.stringify(${CENTRE_PIXEL})`);

		// Open the Group Input's sheet, which holds the root's interface.
		await inputs.click(`${GROUP_INPUT} button[title='Node settings (N)']`);
		await waitFor(inputs, `document.querySelector("[role='dialog']")`, "the sheet");
		expect(
			await evaluateJson<boolean>(
				inputs,
				`JSON.stringify(document.querySelector("[role='dialog']").textContent.includes("Project inputs"))`,
			),
		).toBe(true);
		await inputs.click("[role='dialog'] button[title='Show details']");
		await inputs.click(SHEET_NUMBER);
		// Key events from the DevTools protocol don't run editing commands like Cmd+A.
		await inputs.evaluate(`document.querySelector(${JSON.stringify(SHEET_NUMBER)}).select()`);
		await inputs.type("1");
		await inputs.press("Tab");
		await waitFor(
			inputs,
			`document.querySelector(${JSON.stringify(SHEET_NUMBER)}).value === "1.000"`,
			"the edited default",
		);
		// The vec4f's alpha, left at 0 it would draw nothing.
		await inputs.evaluate(
			`document.querySelectorAll(${JSON.stringify(SHEET_NUMBER)})[3].setAttribute("data-ui-alpha", "")`,
		);
		await inputs.click("[data-ui-alpha]");
		await inputs.evaluate(`document.querySelector("[data-ui-alpha]").select()`);
		await inputs.type("1");
		await inputs.press("Tab");
		await waitFor(
			inputs,
			`document.querySelector("[data-ui-alpha]").value === "1.000"`,
			"the edited alpha",
		);

		await waitForPicture(
			inputs,
			`${CENTRE_PIXEL} !== ${JSON.stringify(before)}`,
			"the preview to change",
		);
		const after = await evaluateJson<string>(inputs, `JSON.stringify(${CENTRE_PIXEL})`);
		expect(Number(after.split(",")[0])).toBeGreaterThan(Number(before.split(",")[0]));
		expect(await takeConsoleErrors(inputs)).toEqual([]);
	});

	test("a value edited before the output was unlinked is drawn when it's linked back", async () => {
		const edited = await evaluateJson<string>(inputs, `JSON.stringify(${CENTRE_PIXEL})`);
		await clickText(inputs, '[role="dialog"] button', "Close");
		await waitFor(inputs, `!document.querySelector("[role='dialog']")`, "the sheet closed");
		const outputLink = `[...document.querySelectorAll(${JSON.stringify(EDGE)})].find((edge) =>
			edge.getAttribute("aria-label").endsWith(" to " + document.querySelector(${JSON.stringify(FRAG_OUTPUT)}).dataset.id))`;
		const middle = await evaluateJson<{ x: number; y: number }>(
			inputs,
			`JSON.stringify((() => {
				const path = (${outputLink}).querySelector("path");
				const at = path.getPointAtLength(path.getTotalLength() / 2).matrixTransform(path.getScreenCTM());
				return { x: at.x, y: at.y };
			})())`,
		);
		await inputs.click(middle.x, middle.y);
		await waitFor(
			inputs,
			`(${outputLink}).classList.contains("selected")`,
			"the link selected",
		);
		await inputs.press("Delete");
		await waitFor(inputs, `!(${outputLink})`, "the link to be deleted");
		await waitForPicture(
			inputs,
			`${CENTRE_PIXEL} !== ${JSON.stringify(edited)}`,
			"the preview without the link",
		);
		const from = await centerOf(inputs, `${GROUP_INPUT} .svelte-flow__handle.source`);
		const to = await centerOf(inputs, `${FRAG_OUTPUT} .svelte-flow__handle.target`);
		await drag(inputs, from, to);
		await waitForPicture(
			inputs,
			`${CENTRE_PIXEL} === ${JSON.stringify(edited)}`,
			"the edited colour again",
		);
		expect(await takeConsoleErrors(inputs)).toEqual([]);
	});
	test("an input shown for two variants is listed under both, and stays when one is removed", async () => {
		const DIALOG = "[role='dialog']";
		/** Picks an item that closes the menu. */
		const pickMenuItem = async (text: string) => {
			await chooseMenuItem(inputs, text);
			await waitFor(inputs, `!document.querySelector('[role="menu"]')`, "the menu closed");
		};
		/** How many fields of the sheet hold `label`: an input is listed once per variant it's shown for. */
		const listed = (label: string) =>
			`[...document.querySelectorAll("${DIALOG} input")].filter((e) => e.value === ${JSON.stringify(label)}).length`;
		await inputs.click(`${GROUP_INPUT} button[title='Node settings (N)']`);
		await waitFor(inputs, `document.querySelector("${DIALOG}")`, "the sheet");

		await openMenuWith(inputs, `${DIALOG} button`, "Add input", "Enum");
		await pickMenuItem("Enum");
		await waitFor(
			inputs,
			`document.querySelectorAll("${DIALOG} input[title='Variant name']").length === 2`,
			"the enum's two variants",
		);
		// The first variant's own picker comes before the sheet's.
		await inputs.evaluate(
			`[...document.querySelectorAll("${DIALOG} button")].find((e) => e.textContent.trim() === "Add input").scrollIntoView({ block: "center" })`,
		);
		await openMenuWith(inputs, `${DIALOG} button`, "Add input", "Float");
		await chooseMenuItem(inputs, "Float");
		await pickMenuItem("f32");
		await waitFor(inputs, `${listed("Input 2")} === 1`, "the input under Option 1");

		await inputs.evaluate(
			`[...document.querySelectorAll("${DIALOG} input")].find((e) => e.value === "Input 2").parentElement.querySelector("button[title='Show details']").scrollIntoView({ block: "center" })`,
		);
		await inputs.evaluate(
			`[...document.querySelectorAll("${DIALOG} input")].find((e) => e.value === "Input 2").parentElement.querySelector("button[title='Show details']").setAttribute("data-ui-details", "")`,
		);
		await inputs.click("[data-ui-details]");
		await waitFor(
			inputs,
			`document.querySelector("${DIALOG}").textContent.includes("Shown while Enum 1 is")`,
			"the variants it's shown for",
		);
		await clickText(inputs, `${DIALOG} button`, "Option 2");
		await waitFor(inputs, `${listed("Input 2")} === 2`, "the input under both variants");

		// Removing Option 1 keeps the input, shown for Option 2.
		await inputs.click(`${DIALOG} button[title='Remove variant and its inputs']`);
		await waitFor(
			inputs,
			`document.querySelectorAll("${DIALOG} input[title='Variant name']").length === 1`,
			"one variant left",
		);
		expect(await evaluateJson<number>(inputs, `JSON.stringify(${listed("Input 2")})`)).toBe(1);
		expect(
			await evaluateJson<string>(
				inputs,
				`JSON.stringify(document.querySelector("${DIALOG} input[title='Variant name']").value)`,
			),
		).toBe("Option 2");
		await clickText(inputs, `${DIALOG} button`, "Close");
		await waitFor(inputs, `!document.querySelector("${DIALOG}")`, "the sheet closed");
		expect(await takeConsoleErrors(inputs)).toEqual([]);
	});
});

/** The names of a zip's entries, read from its central directory. */
function zipNames(bytes: Uint8Array): string[] {
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	let end = -1;
	for (let at = bytes.length - 22; at >= 0; at--) {
		if (view.getUint32(at, true) === 0x06054b50) {
			end = at;
			break;
		}
	}
	if (end < 0) throw new Error("the download isn't a zip");
	const decoder = new TextDecoder();
	const names: string[] = [];
	let at = view.getUint32(end + 16, true);
	for (let n = 0; n < view.getUint16(end + 10, true); n++) {
		if (view.getUint32(at, true) !== 0x02014b50)
			throw new Error("the zip's directory is broken");
		const length = view.getUint16(at + 28, true);
		names.push(decoder.decode(bytes.subarray(at + 46, at + 46 + length)));
		at += 46 + length + view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
	}
	return names;
}

describe("exporting a component", () => {
	test("exports the default scene inline as a Svelte component, with the player beside it", async () => {
		await startTest();
		await openMenuWith(view, '[role="menubar"] button', "File", "Export as component");
		await clickText(view, '[role="menuitem"]', "Export as component");
		await waitFor(
			view,
			`document.querySelector('[role="dialog"]')?.textContent.includes("Export as component") === true`,
			"the export dialog",
		);
		await clickText(view, '[role="dialog"] button', "Inline");
		// The target is a select: open it, then move from the chosen element to Svelte with the keys.
		await clickText(view, '[role="dialog"] button', "Custom Element only");
		await waitFor(
			view,
			`[...document.querySelectorAll('[role="option"]')].some((e) => (e.textContent ?? "").trim().startsWith("Svelte 5"))`,
			"the Svelte option",
		);
		await view.press("ArrowDown");
		await view.press("Enter");

		const { name, base64 } = await catchZipDownload(view, () =>
			clickText(view, '[role="dialog"] button', "Export"),
		);
		const bytes = Buffer.from(base64, "base64");
		expect(name).toBe("my-shader.zip");
		const names = zipNames(new Uint8Array(bytes));
		expect(names).toContain("my-shader.ts");
		expect(names.some((n) => n.endsWith(".svelte"))).toBe(true);
		expect(names).toContain("project.bin");
		expect(names).toContain("player/js/element.js");
		expect(names.filter((n) => /^player\/wasm\/[^/]+\.wasm$/.test(n))).toHaveLength(1);
		expect(await takeConsoleErrors(view)).toEqual([]);
	});
});

/**
 * The zip the editor downloads during `act`, caught where it's made, and kept from the browser:
 * the file's name and its bytes as base64.
 */
async function catchZipDownload(
	view: Bun.WebView,
	act: () => Promise<void>,
): Promise<{ name: string; base64: string }> {
	// A promise rather than `waitFor`: reading the blob changes no DOM, and `waitFor` re-checks only on DOM changes and input.
	await view.evaluate(`(() => {
		window.__originals = { create: URL.createObjectURL, click: HTMLAnchorElement.prototype.click };
		let name;
		window.__zip = new Promise((resolve) => {
			URL.createObjectURL = function (blob) {
				if (["application/zip", "application/octet-stream"].includes(blob.type)) {
					const reader = new FileReader();
					reader.onload = () => resolve({ name, data: String(reader.result) });
					reader.readAsDataURL(blob);
				}
				return window.__originals.create.call(URL, blob);
			};
		});
		HTMLAnchorElement.prototype.click = function () {
			name = this.download;
		};
	})()`);
	try {
		await act();
		const { name, data } = await evaluateJson<{ name: string; data: string }>(
			view,
			`(async () => JSON.stringify(await Promise.race([
				window.__zip,
				new Promise((_, reject) => setTimeout(() => reject(new Error("timed out waiting for the zip to download")), 30_000)),
			])))()`,
		);
		return { name, base64: data.slice(data.indexOf(",") + 1) };
	} finally {
		await view.evaluate(`(() => {
			URL.createObjectURL = window.__originals.create;
			HTMLAnchorElement.prototype.click = window.__originals.click;
		})()`);
	}
}

describe("replacing the open project", () => {
	/**
	 * Leaves the open project with a node the saved scene lacks, unsaved: a project
	 * picked over it is one that asks first. Returns the picked project's bundle and
	 * the drawn view of the open project, from before the node was added.
	 */
	async function unsavedOverPicked(): Promise<{ other: string; before: Drawn }> {
		await addNode("sin", SIN);
		const other = await saveBundle();
		await undo();
		return { other, before: await drawn() };
	}

	test("asks before a picked project replaces unsaved changes, and Cancel keeps the open one", async () => {
		await startTest();
		const original = await saveBundle();
		const { other, before } = await unsavedOverPicked();

		expect(await pickOver(view, other)).toBe(true);
		await waitFor(
			view,
			`document.activeElement?.textContent?.trim() === "Cancel"`,
			"Cancel focused in the question",
		);
		await expectDrawn(before, "the open project kept while the question is shown");

		await clickText(view, '[role="alertdialog"] button', "Cancel");
		await waitFor(view, `!(${REPLACE_QUESTION_SHOWN})`, "the question closed");
		await expectDrawn(before, "the open project kept after Cancel");

		await uploadBundle(view, original);
		await expectDrawn(loaded, "the scene back");
		await expectNoErrors();
	});

	test("keeps its links drawn through an add, undo, redo, a save, the question and an upload", async () => {
		await startTest();
		const original = await saveBundle();
		await watchLinks(view, NODE, EDGE);
		try {
			await addNode("sin", SIN);
			const other = await saveBundle();
			await undo();
			await redo();
			await undo();
			expect(await pickOver(view, other)).toBe(true);
			await clickText(view, '[role="alertdialog"] button', "Cancel");
			await waitFor(view, `!(${REPLACE_QUESTION_SHOWN})`, "the question closed");
			await uploadBundle(view, original);
			await expectDrawn(loaded, "the scene back");
			await settleFrames(view);
			expect(await takeLinkGaps(view)).toEqual([]);
		} finally {
			await stopWatchingLinks(view);
		}
		await expectNoErrors();
	});

	test("replaces the open project with the picked one once the question is answered with Replace", async () => {
		await startTest();
		const original = await saveBundle();
		const { other } = await unsavedOverPicked();

		expect(await pickOver(view, other)).toBe(true);
		await clickText(view, '[role="alertdialog"] button', "Replace");
		await expectDrawn({ nodes: loaded.nodes + 1, edges: loaded.edges }, "the picked project");

		await uploadBundle(view, original);
		await expectDrawn(loaded, "the scene back");
		await expectNoErrors();
	});
});

describe("deleting after a project is loaded over the open one", () => {
	/** The ends of each link drawn, by link id: its source and its target node. */
	async function linkEnds(): Promise<Record<string, string[]>> {
		return evaluateJson<Record<string, string[]>>(
			view,
			`JSON.stringify(Object.fromEntries([...document.querySelectorAll(${JSON.stringify(EDGE)})].map((edge) => {
				const m = /^Edge from (\\S+) to (\\S+)$/.exec(edge.getAttribute("aria-label") ?? "");
				return [edge.dataset.id, [m[1], m[2]]];
			})))`,
		);
	}

	/**
	 * A node to delete: the source of a link that leaves a node wide enough to
	 * click on its left edge (a reroute is too narrow), and that isn't in `avoid`.
	 */
	async function linkSourceOutside(avoid: string[]): Promise<string> {
		return evaluateJson<string>(
			view,
			`JSON.stringify((() => {
				const avoid = ${JSON.stringify(avoid)};
				for (const edge of document.querySelectorAll(${JSON.stringify(EDGE)})) {
					const source = /^Edge from (\\S+) to/.exec(edge.getAttribute("aria-label"))[1];
					const node = document.querySelector('.svelte-flow__node[data-id="' + source + '"]');
					if (node && !avoid.includes(source) && node.getBoundingClientRect().width > 20) return source;
				}
				throw new Error("no link leaves a wide node outside the selection");
			})())`,
		);
	}

	/** Clicks the middle of the first link, selecting it. */
	async function selectFirstLink() {
		const at = await evaluateJson<{ x: number; y: number }>(
			view,
			`JSON.stringify((() => {
				const path = document.querySelector(".svelte-flow__edge-interaction") ?? document.querySelector(".svelte-flow__edge path");
				const middle = path.getPointAtLength(path.getTotalLength() / 2);
				const m = path.getScreenCTM();
				return { x: middle.x * m.a + middle.y * m.c + m.e, y: middle.x * m.b + middle.y * m.d + m.f };
			})())`,
		);
		await view.click(at.x, at.y);
		await waitFor(
			view,
			`document.querySelector(${JSON.stringify(`${EDGE}.selected`)}) !== null`,
			"a link selected",
		);
	}

	/**
	 * Loads a project of the open scene plus one more node, over the scene,
	 * then deletes a node with links in it. Only that node may go.
	 */
	async function deleteAfterLoad(selectLinkFirst: boolean, selectLinkInProject = false) {
		await startTest();
		const original = await saveBundle();
		const loadedDrawn = await drawn();

		await addNode("sin", SIN);
		if (selectLinkInProject) await selectFirstLink();
		const loadedProject = await saveBundle();
		await undo();
		await expectDrawn(loadedDrawn, "the scene back before the load");

		try {
			if (selectLinkFirst) await selectFirstLink();
			const selected = await evaluateJson<string[]>(
				view,
				`JSON.stringify([...document.querySelectorAll(${JSON.stringify(`${EDGE}.selected`)})].map((e) => e.dataset.id))`,
			);
			const ends = await linkEnds();
			const avoid = selected.flatMap((id) => ends[id] ?? []);
			await uploadBundle(view, loadedProject);
			const projectDrawn = { nodes: loadedDrawn.nodes + 1, edges: loadedDrawn.edges };
			await expectDrawn(projectDrawn, "the loaded project");

			const node = await linkSourceOutside(avoid);
			const linksBefore = await linkEnds();
			const expectedLinks = Object.keys(linksBefore)
				.filter((id) => !linksBefore[id]?.includes(node))
				.sort();
			await selectNode(`${NODE}[data-id="${node}"]`);
			await view.press("Delete");
			await waitFor(
				view,
				`!document.querySelector(${JSON.stringify(`${NODE}[data-id="${node}"]`)})`,
				"the node deleted",
			);
			await expectDrawn(
				{ nodes: projectDrawn.nodes - 1, edges: expectedLinks.length },
				"the node deleted with its links only",
			);
			// The same links, not just as many: a link selected before the load can't go with it.
			expect(Object.keys(await linkEnds()).sort()).toEqual(expectedLinks);
		} finally {
			await uploadBundle(view, original);
			await expectDrawn(loadedDrawn, "the default scene back");
		}
		await expectNoErrors();
	}

	test("deleting a node after loading a project over a selected link removes only that node", async () => {
		await deleteAfterLoad(true);
	});

	test("deleting a node after loading a project over the open one removes only that node", async () => {
		await deleteAfterLoad(false);
	});

	test("deleting a node after loading a project saved with a link selected removes only that node", async () => {
		await deleteAfterLoad(false, true);
	});
});

describe("one undo step per action", () => {
	const SPEED = "[data-ui-speed]";

	/** Where the nodes `ids` are, as their elements are placed. */
	async function positions(ids: string[]): Promise<string[]> {
		return evaluateJson<string[]>(
			view,
			`JSON.stringify(${JSON.stringify(ids)}.map((id) => document.querySelector('.svelte-flow__node[data-id="' + id + '"]').style.transform))`,
		);
	}

	async function waitForPositions(ids: string[], expected: string[], what: string) {
		await waitFor(
			view,
			`JSON.stringify(${JSON.stringify(ids)}.map((id) => document.querySelector('.svelte-flow__node[data-id="' + id + '"]').style.transform)) === ${JSON.stringify(JSON.stringify(expected))}`,
			what,
		);
	}

	/** A point on a node's header, clear of its controls. */
	async function header(id: string): Promise<{ x: number; y: number }> {
		return evaluateJson<{ x: number; y: number }>(
			view,
			`JSON.stringify((() => { const r = document.querySelector('.svelte-flow__node[data-id="${id}"]').getBoundingClientRect(); return { x: r.left + 3, y: r.top + r.height / 2 }; })())`,
		);
	}

	/** Removes what a test added, one undo step each, and checks the scene is back. */
	async function undoAll(steps: number) {
		for (let i = 0; i < steps; i++) await undo();
		await expectDrawn(loaded, "the scene back");
		await expectNoErrors();
	}

	async function markSpeed(): Promise<string> {
		await view.evaluate(
			`[...document.querySelectorAll(".svelte-flow__node-declare")].find((n) => n.textContent.includes("Speed"))?.querySelector("input[aria-label='Numeric value']")?.setAttribute("data-ui-speed", "")`,
		);
		await waitFor(view, `document.querySelector("${SPEED}")`, "the Speed value");
		return String(await view.evaluate(`document.querySelector("${SPEED}").value`));
	}

	async function waitForSpeed(value: string) {
		await waitFor(
			view,
			`document.querySelector("${SPEED}").value === ${JSON.stringify(value)}`,
			`Speed to be ${value}`,
			undefined,
			`document.querySelector("${SPEED}")?.value`,
		);
	}

	test("undoes a whole scrub of a value at once", async () => {
		await startTest();
		const original = await markSpeed();
		const from = await settledCenterOf(view, SPEED);
		await drag(view, from, { x: from.x + 60, y: from.y }, 20);
		await settleFrames(view);
		expect(await view.evaluate(`document.querySelector("${SPEED}").value`)).not.toBe(original);

		await undo();
		await waitForSpeed(original);
		await expectNoErrors();
	});

	test("a drag that reaches a side button before the pointer lock is granted still scrubs", async () => {
		await startTest();
		const original = await markSpeed();
		const from = await settledCenterOf(view, SPEED);
		// A grant that comes late, as on a busy machine: the first move, 6 px right, lands on the
		// field's right side button before it, and the rest of the drag goes on with the lock.
		await view.evaluate(`(() => {
			const request = Element.prototype.requestPointerLock;
			window.__restoreLock = () => { Element.prototype.requestPointerLock = request; };
			Element.prototype.requestPointerLock = function (options) {
				return new Promise((resolve) => setTimeout(resolve, 200)).then(() => request.call(this, options));
			};
		})()`);
		try {
			await drag(view, from, { x: from.x + 60, y: from.y }, 10);
		} finally {
			await view.evaluate(`window.__restoreLock()`);
		}
		await settleFrames(view);
		expect(await view.evaluate(`document.querySelector("${SPEED}").value`)).not.toBe(original);

		await undo();
		await waitForSpeed(original);
		await expectNoErrors();
	});

	test("undoes a value typed character by character at once", async () => {
		await startTest();
		const original = await markSpeed();
		await view.click(SPEED);
		await view.evaluate(`document.querySelector("${SPEED}").select()`);
		// All in one task: keys sent one at a time can arrive a pause apart on a loaded machine,
		// which ends the undo step.
		await view.evaluate(
			`[..."125"].map((key) => document.execCommand("insertText", false, key))`,
		);
		await view.press("Tab");
		await waitForSpeed("125.000");

		await undo();
		await waitForSpeed(original);
		await expectNoErrors();
	});

	// Nodes are too small to drag by parts at the fitted zoom, and the canvas is full.
	describe("on new nodes, up close", () => {
		/** Points of the empty canvas the view is zoomed in over. */
		let spots: { x: number; y: number }[] = [];

		beforeAll(async () => {
			const pane = await evaluateJson<{ left: number; top: number; width: number }>(
				view,
				`JSON.stringify(document.querySelector(".svelte-flow__pane").getBoundingClientRect())`,
			);
			const over = { x: pane.left + pane.width / 2, y: pane.top + 40 };
			for (let i = 0; i < 4; i++) {
				await view.cdp("Input.dispatchMouseEvent", {
					type: "mouseWheel",
					...over,
					deltaX: 0,
					deltaY: -340,
				});
				await settleFrames(view);
			}
			spots = [0.2, 0.65].map((at) => ({
				x: pane.left + pane.width * at,
				y: pane.top + 120,
			}));
		});

		afterAll(async () => {
			await view.click(".svelte-flow__controls-fitview");
		});

		/** Adds a node at the spot `at`, and returns its id. */
		async function addNodeAt(search: string, at: number): Promise<string> {
			const selector = `.svelte-flow__node-${search}`;
			const ids = `JSON.stringify([...document.querySelectorAll("${selector}")].map((n) => n.dataset.id))`;
			const existing = new Set(await evaluateJson<string[]>(view, ids));
			const spot = spots[at] ?? { x: 0, y: 0 };
			await view.click(spot.x, spot.y);
			await view.press("A", { modifiers: ["Shift"] });
			await view.click(ADD_SEARCH);
			await view.type(search);
			await view.press("Enter");
			await waitFor(
				view,
				`document.querySelectorAll("${selector}").length === ${String(existing.size + 1)} && !document.querySelector('${ADD_SEARCH}')`,
				`a new ${search} node`,
			);
			const added = (await evaluateJson<string[]>(view, ids)).find((id) => !existing.has(id));
			if (added === undefined) throw new Error(`the added ${search} node has no id`);
			return added;
		}

		/** G by its key code, which is what the canvas goes by; 4 is Meta. */
		async function pressG(modifiers = 0) {
			const key = { key: "g", code: "KeyG", windowsVirtualKeyCode: 71, modifiers };
			await view.cdp("Input.dispatchKeyEvent", { type: "keyDown", ...key });
			await view.cdp("Input.dispatchKeyEvent", { type: "keyUp", ...key });
		}

		async function addTwoSins(): Promise<[string, string]> {
			return [await addNodeAt("sin", 0), await addNodeAt("sin", 1)];
		}

		test("undoes a whole node drag at once", async () => {
			await startTest();
			const [id] = await addTwoSins();
			const before = await positions([id]);
			const from = await header(id);
			await drag(view, from, { x: from.x + 60, y: from.y + 40 });
			await settleFrames(view);
			expect(await positions([id])).not.toEqual(before);

			await undo();
			await waitForPositions([id], before, "the node back where it was");
			await undoAll(2);
		});

		test("undoes a drag of several nodes at once", async () => {
			await startTest();
			const ids = await addTwoSins();
			const [first, second] = ids;
			await selectNode(`${NODE}[data-id="${first}"]`);
			const other = await header(second);
			// The canvas follows the key itself, not the click's modifiers.
			const held =
				SHORTCUT === "Meta"
					? { key: "Meta", code: "MetaLeft", windowsVirtualKeyCode: 91 }
					: { key: "Control", code: "ControlLeft", windowsVirtualKeyCode: 17 };
			const modifiers = SHORTCUT === "Meta" ? 4 : 2;
			await view.cdp("Input.dispatchKeyEvent", { type: "keyDown", ...held, modifiers });
			await view.click(other.x, other.y, { modifiers: [SHORTCUT] });
			await view.cdp("Input.dispatchKeyEvent", { type: "keyUp", ...held });
			await waitFor(
				view,
				`document.querySelectorAll(${JSON.stringify(`${SIN}.selected`)}).length === 2`,
				"both nodes selected",
			);
			const before = await positions(ids);
			const from = await header(first);
			await drag(view, from, { x: from.x + 50, y: from.y - 40 });
			await settleFrames(view);
			const after = await positions(ids);
			expect(after[0]).not.toEqual(before[0]);
			expect(after[1]).not.toEqual(before[1]);

			await undo();
			await waitForPositions(ids, before, "both nodes back where they were");
			await undoAll(2);
		});

		test("undoes a whole drag of a curve's point at once", async () => {
			await startTest();
			const CURVE = ".svelte-flow__node-curve svg[role='application']";
			await addNodeAt("curve", 0);
			const curve = `document.querySelector("${CURVE} path.stroke-foreground").getAttribute("d")`;
			const before = String(await view.evaluate(curve));
			// The linear curve's middle: pressing it adds a point, which the drag moves.
			const from = await centerOf(view, CURVE);
			await drag(view, from, { x: from.x + 20, y: from.y - 30 });
			await settleFrames(view);
			expect(await view.evaluate(curve)).not.toBe(before);

			await undo();
			await waitFor(
				view,
				`${curve} === ${JSON.stringify(before)}`,
				"the curve back as it was",
			);
			await undoAll(1);
		});

		test("leaves no step open after a grab is cancelled", async () => {
			await startTest();
			const [id] = await addTwoSins();
			const before = await positions([id]);
			await selectNode(`${NODE}[data-id="${id}"]`);
			const at = await header(id);
			await view.cdp("Input.dispatchMouseEvent", { type: "mouseMoved", ...at });
			await pressG();
			await view.cdp("Input.dispatchMouseEvent", {
				type: "mouseMoved",
				x: at.x + 40,
				y: at.y + 30,
			});
			await view.press("Escape");
			await waitForPositions([id], before, "the grab cancelled");

			// A grab still holding its step would fold these two edits into one.
			await addNodeAt("cos", 0);
			await addNodeAt("cos", 1);
			await undo();
			await expectDrawn({ nodes: loaded.nodes + 3, edges: loaded.edges }, "one step undone");
			await undoAll(3);
		});

		test("ends a drag's step when the window loses focus before the release", async () => {
			await startTest();
			const [id] = await addTwoSins();
			const before = await positions([id]);
			const from = await header(id);
			const send = (type: string, x: number, y: number) =>
				view.cdp("Input.dispatchMouseEvent", {
					type,
					x,
					y,
					button: "left",
					buttons: type === "mouseReleased" ? 0 : 1,
					clickCount: 1,
				});
			await send("mousePressed", from.x, from.y);
			await send("mouseMoved", from.x + 30, from.y + 20);
			await send("mouseMoved", from.x + 60, from.y + 40);
			await view.evaluate(`window.dispatchEvent(new Event("blur"))`);
			await send("mouseReleased", from.x + 60, from.y + 40);
			await settleFrames(view);
			expect(await positions([id])).not.toEqual(before);
			await undo();
			await waitForPositions([id], before, "the drag undone as one step");
			await undoAll(2);
		});

		test("offers to remove a group once its last node is deleted", async () => {
			await startTest();
			const PRUNE = "Remove all unused group references";
			const disabled = `[...document.querySelectorAll('[role="menuitem"]')].find((e) => e.textContent.trim().startsWith("${PRUNE}"))?.hasAttribute("data-disabled")`;
			const openEdit = () => openMenuWith(view, '[role="menubar"] button', "Edit", PRUNE);
			await openEdit();
			expect(await view.evaluate(disabled)).toBe(true);
			await view.press("Escape");

			const ids = `JSON.stringify([...document.querySelectorAll(${JSON.stringify(GROUP)})].map((n) => n.dataset.id))`;
			const existing = new Set(await evaluateJson<string[]>(view, ids));
			const [id] = await addTwoSins();
			await selectNode(`${NODE}[data-id="${id}"]`);
			await pressG(4);
			await waitFor(
				view,
				`document.querySelectorAll(${JSON.stringify(GROUP)}).length === ${String(existing.size + 1)}`,
				"the group",
			);
			const group = (await evaluateJson<string[]>(view, ids)).find((g) => !existing.has(g));
			await selectNode(`${NODE}[data-id="${String(group)}"]`);
			await view.press("Delete");
			await openEdit();
			expect(await view.evaluate(disabled)).toBe(false);
			await view.press("Escape");
			await undoAll(4);
		});
	});
});

describe("compute zones", () => {
	const COMPUTE_OUTPUT = ".svelte-flow__node-compute-output";
	const ZONE_BUBBLE = ".zone-bubble";
	const WORKGROUP = "[role='dialog'] button[title='Workgroup']";
	const REFUSAL = "[role='dialog'] [role='alert']";
	const CUSTOM_COMPUTE = ".svelte-flow__node-custom-compute";
	/** The open popover: its content has no role. */
	const POPOVER = "[data-state=open][data-side]";

	/** Types a name into the last field of `fields` and commits it with Enter. */
	async function renameLast(fields: string, name: string) {
		const field = `[...document.querySelectorAll(${JSON.stringify(fields)})].at(-1)`;
		await view.evaluate(`(${field}.focus(), ${field}.select())`);
		await view.type(name);
		await view.press("Enter");
	}

	/** Opens the type menu at `trigger` and picks `type`, through the submenu `group`. */
	async function pickType(trigger: string, group: string, type: string, done: string) {
		await clickAt(trigger);
		await chooseMenuItem(view, group);
		await chooseMenuItem(view, type);
		await waitFor(view, done, `the ${type} picked`);
		await waitFor(view, `!document.querySelector('[role="menu"]')`, "the type menu closed");
	}

	/** Whether a button of `buttons` shows `text`. */
	const showing = (buttons: string, text: string) =>
		`[...document.querySelectorAll(${JSON.stringify(buttons)})].some((e) => (e.textContent ?? "").trim() === ${JSON.stringify(text)})`;

	/** Opens the sockets popover of the Custom Compute node. */
	async function openSockets() {
		await clickAt(`${CUSTOM_COMPUTE} button[title='Edit sockets']`);
		await waitFor(view, `document.querySelector("${POPOVER}")`, "the popover");
	}

	async function clickAt(selector: string) {
		// A control scrolled out of its popover would be clicked outside it, which closes the popover.
		await view.evaluate(
			`document.querySelector(${JSON.stringify(selector)})?.scrollIntoView({ block: "center" })`,
		);
		const at = await settledCenterOf(view, selector);
		await view.click(at.x, at.y);
	}

	/**
	 * Opens a select and picks `option` once both have stopped moving, then waits
	 * for `done`: one attempt, as `pickType` makes, so a lost click fails the test.
	 */
	async function pickFromSelect(trigger: string, option: string, done: string, what: string) {
		await clickAt(trigger);
		const at = await settledCenterOf(view, '[role="option"]', { text: option });
		await view.click(at.x, at.y);
		await waitFor(view, done, what);
	}

	test("creates a compute zone, draws it in its colour, and sets its workgroup size", async () => {
		await startTest();
		const before = await addNode("Compute Zone", COMPUTE_OUTPUT);
		await waitFor(
			view,
			`[...document.querySelectorAll(${JSON.stringify(ZONE_BUBBLE)})].some((p) => p.style.getPropertyValue("--zone-color") === "var(--color-zone-compute)")`,
			"the compute zone's bubble in its colour",
		);

		// The node is too small at this zoom to click reliably, so its settings button is pressed directly.
		await view.evaluate(
			`document.querySelector(${JSON.stringify(`${COMPUTE_OUTPUT} button[title='Node settings (N)']`)}).click()`,
		);
		await waitFor(
			view,
			`document.querySelector(${JSON.stringify(WORKGROUP)})`,
			"the zone's settings",
		);

		await pickFromSelect(
			WORKGROUP,
			"16 × 16",
			`document.querySelector(${JSON.stringify(WORKGROUP)}).textContent.includes("16 × 16")`,
			"the workgroup set to 16 × 16",
		);
		await waitFor(
			view,
			`document.querySelector(${JSON.stringify(WORKGROUP)}).textContent.includes("16 × 16")`,
			"the workgroup set to 16 × 16",
		);

		// Texels of 8 by 8 don't fit a 4 by 4 workgroup: the core's reason is shown and the setting is kept.
		await pickFromSelect(
			WORKGROUP,
			"4 × 4",
			`document.querySelector(${JSON.stringify(REFUSAL)})`,
			"the refusal",
		);
		expect(
			await evaluateJson<string>(
				view,
				`JSON.stringify(document.querySelector(${JSON.stringify(REFUSAL)}).textContent)`,
			),
		).toContain("lower the texels first");
		expect(
			await evaluateJson<boolean>(
				view,
				`JSON.stringify(document.querySelector(${JSON.stringify(WORKGROUP)}).textContent.includes("16 × 16"))`,
			),
		).toBe(true);

		await clickText(view, '[role="dialog"] button', "Close");
		await waitFor(view, `!document.querySelector("[role='dialog']")`, "the sheet closed");
		await undo();
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(COMPUTE_OUTPUT)}).length === ${String(before)}`,
			"the compute zone undone",
		);
		await expectNoErrors();
	});

	test("a Custom Compute node's output can be a buffer, with a mode and a length", async () => {
		await startTest();
		const before = await addNode("Custom Compute", CUSTOM_COMPUTE);
		await view.press("Escape");
		await waitFor(view, `!document.querySelector(${JSON.stringify(ADD_SEARCH)})`, "no menu");
		await openSockets();

		const type = `${POPOVER} button[title='Item type']`;
		const mode = `${POPOVER} button[title='How writes to an element combine']`;
		const length = `[...document.querySelectorAll(${JSON.stringify(CUSTOM_COMPUTE)})].at(-1).textContent.includes("color length")`;
		await pickType(type, "Buffer", "u32", `document.querySelector(${JSON.stringify(mode)})`);
		await waitFor(view, length, "the buffer's length on the node");
		await pickFromSelect(mode, "Atomic add", showing(mode, "Atomic add"), "the mode set");
		await pickType(type, "Buffer", "vec2f", showing(mode, "Write"));
		await pickType(type, "Float", "vec4f", `!document.querySelector(${JSON.stringify(mode)})`);
		await waitFor(view, `!(${length})`, "no length left");

		await view.press("Escape");
		await waitFor(view, `!document.querySelector("${POPOVER}")`, "the popover closed");
		// Adding the node and the four changes to its item are the undo steps.
		for (let i = 0; i < 5; i++) await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(CUSTOM_COMPUTE)}).length === ${String(before)}`,
			"the custom compute node undone",
		);
		await expectNoErrors();
	});

	test("a type menu opens by keyboard the first time, gives the focus back on Escape and opens again", async () => {
		await startTest();
		const before = await addNode("Custom Compute", CUSTOM_COMPUTE);
		await view.press("Escape");
		await waitFor(view, `!document.querySelector(${JSON.stringify(ADD_SEARCH)})`, "no menu");
		await openSockets();

		const type = `${POPOVER} button[title='Item type']`;
		const mode = `${POPOVER} button[title='How writes to an element combine']`;
		const typeFocused = `document.activeElement === document.querySelector(${JSON.stringify(type)})`;
		const menuOpen = `!!document.querySelector('[role="menu"]')`;
		const menuClosed = `!document.querySelector('[role="menu"]')`;

		// The first opening: Enter on the focused button.
		await view.evaluate(`document.querySelector(${JSON.stringify(type)}).focus()`);
		await view.press("Enter");
		await waitFor(view, menuOpen, "the type menu opened by Enter");
		await view.press("Escape");
		await waitFor(view, menuClosed, "the type menu closed");
		await waitFor(view, typeFocused, "the focus back on the type button");

		// A second opening, by the arrow keys this time, then by the pointer.
		await view.press("ArrowDown");
		await waitFor(view, menuOpen, "the type menu opened again by ArrowDown");
		await waitFor(
			view,
			`document.activeElement?.closest('[role="menu"]') !== null`,
			"the focus in the menu",
		);
		// The first opening of a submenu by keyboard: Buffer is the last entry.
		await view.press("End");
		await waitFor(
			view,
			`document.activeElement?.textContent.trim().startsWith("Buffer")`,
			"the Buffer entry focused",
		);
		await view.press("ArrowRight");
		await waitFor(
			view,
			`document.querySelectorAll('[role="menu"]').length === 2 && [...document.querySelectorAll('[role="menu"]')].at(-1).contains(document.activeElement)`,
			"the focus on the submenu's first entry",
		);
		await view.press("ArrowLeft");
		await waitFor(
			view,
			`document.querySelectorAll('[role="menu"]').length === 1`,
			"the submenu closed",
		);
		await view.press("Escape");
		await waitFor(view, menuClosed, "the type menu closed again");
		await pickType(type, "Buffer", "u32", `document.querySelector(${JSON.stringify(mode)})`);

		await view.press("Escape");
		await waitFor(view, `!document.querySelector("${POPOVER}")`, "the popover closed");
		// The node's addition and the type change are the undo steps.
		await undo();
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(CUSTOM_COMPUTE)}).length === ${String(before)}`,
			"the custom compute node undone",
		);
		await expectNoErrors();
	});

	test("a Simulation zone's buffer item is added, retyped and removed in its settings", async () => {
		await startTest();
		const output = ".svelte-flow__node-simulation-output";
		const input = ".svelte-flow__node-simulation-input";
		const before = await addNode("Simulation Zone", output);
		await view.evaluate(
			`[...document.querySelectorAll(${JSON.stringify(`${output} button[title='Node settings (N)']`)})].at(-1).click()`,
		);
		const names = "[role='dialog'] input[aria-label='Item name']";
		await waitFor(view, `document.querySelector(${JSON.stringify(names)})`, "the settings");
		const items = await countNodes(view, names);
		const count = (n: number) =>
			`document.querySelectorAll(${JSON.stringify(names)}).length === ${String(n)}`;
		const hasLength = `[...document.querySelectorAll(${JSON.stringify(input)})].at(-1).textContent.includes("Value 2 length")`;

		await view.evaluate(
			`document.querySelector("[role='dialog'] button[title='Add an item']").scrollIntoView()`,
		);
		await pickType(
			"[role='dialog'] button[title='Add an item']",
			"Buffer",
			"u32",
			count(items + 1),
		);
		await waitFor(view, hasLength, "the buffer's length on the Simulation Input");

		const added = "[role='dialog'] button[title='Item type']";
		await view.evaluate(
			`[...document.querySelectorAll(${JSON.stringify(added)})].at(-1).setAttribute("data-added", "")`,
		);
		await pickType(
			"[role='dialog'] [data-added]",
			"Buffer",
			"vec4f",
			showing(added, "buffer<vec4f>"),
		);

		await view.evaluate(
			`[...document.querySelectorAll("[role='dialog'] button[title='Remove item']")].at(-1).click()`,
		);
		await waitFor(view, count(items), "the item removed");
		await waitFor(view, `!(${hasLength})`, "its length gone");

		await clickText(view, '[role="dialog"] button', "Close");
		await waitFor(view, `!document.querySelector("[role='dialog']")`, "the sheet closed");
		for (let i = 0; i < 4; i++) await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(output)}).length === ${String(before)}`,
			"the simulation zone undone",
		);
		await expectNoErrors();
	});

	test("a Custom Compute node's outputs are items, and its dispatch is set in its popover", async () => {
		await startTest();
		const before = await addNode("Custom Compute", CUSTOM_COMPUTE);
		// The add menu can stay open after its node is added, and would catch the popover's click.
		await view.press("Escape");
		await waitFor(
			view,
			`!document.querySelector(${JSON.stringify(ADD_SEARCH)})`,
			"the add menu to close",
		);
		await waitFor(
			view,
			`document.querySelector(${JSON.stringify(`${CUSTOM_COMPUTE} textarea[aria-label='WGSL code']`)})?.value.includes("textureLoad(image, texel, 0)")`,
			"the default body",
		);
		// The dispatch settings are on the popover only, not repeated on the node.
		expect(
			await evaluateJson<number>(
				view,
				`JSON.stringify(document.querySelectorAll(${JSON.stringify(`${CUSTOM_COMPUTE} button[title='Workgroup']`)}).length)`,
			),
		).toBe(0);

		await openSockets();

		const itemName = `${POPOVER} input[aria-label='Item name']`;
		const outputsBefore = await countNodes(view, itemName);
		await pickType(
			`${POPOVER} button[title='Add an item']`,
			"Float",
			"vec4f",
			`document.querySelectorAll(${JSON.stringify(itemName)}).length === ${String(outputsBefore + 1)}`,
		);
		await renameLast(itemName, "glow");
		await waitFor(
			view,
			`[...document.querySelectorAll(${JSON.stringify(itemName)})].at(-1).value === "glow"`,
			"the output renamed to glow",
		);

		// texel is a name the body is given, so the core refuses it and the old name stays.
		await renameLast(itemName, "texel");
		await waitFor(
			view,
			`[...document.querySelectorAll(${JSON.stringify(itemName)})].at(-1).className.includes("ring-destructive")`,
			"the refused name marked",
		);
		expect(
			await evaluateJson<string>(
				view,
				`JSON.stringify([...document.querySelectorAll(${JSON.stringify(itemName)})].at(-1).value)`,
			),
		).toBe("glow");

		await pickFromSelect(
			`${POPOVER} button[title='Workgroup']`,
			"4 × 4",
			`document.querySelector("${POPOVER} button[title='Workgroup']").textContent.includes("4 × 4")`,
			"the workgroup set to 4 × 4",
		);

		// Texels of 16 by 16 don't fit a 4 by 4 workgroup: the core's reason is shown.
		await waitFor(
			view,
			`!document.querySelector('[role="option"]')`,
			"the workgroup menu closed",
		);
		await pickFromSelect(
			`${POPOVER} button[title='Texels']`,
			"16 × 16",
			`document.querySelector("${POPOVER} [role='alert']")`,
			"the refusal",
		);
		expect(
			await evaluateJson<string>(
				view,
				`JSON.stringify(document.querySelector("${POPOVER} [role='alert']").textContent)`,
			),
		).toContain("lower the texels first");

		await view.press("Escape");
		await waitFor(view, `!document.querySelector("${POPOVER}")`, "the popover closed");
		// Adding the node, adding the output, renaming it and setting the workgroup are the undo steps.
		for (let i = 0; i < 4; i++) await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(CUSTOM_COMPUTE)}).length === ${String(before)}`,
			"the custom compute node undone",
		);
		await expectNoErrors();
	});
});

/** A link that leaves the project without a plan, made as a step of a longer edit. */
describe("a link a node further on can't take", () => {
	const PREVIEW = '[aria-label="Preview"]';
	const ALERT = `${PREVIEW} [role="alert"]`;
	const CENTRE_PIXEL = `(() => {
		const canvas = document.querySelector(${JSON.stringify(`${PREVIEW} canvas`)});
		const { data } = canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
		return [...data].join(",");
	})()`;

	let widened: Bun.WebView;

	beforeAll(async () => {
		widened = await openEditor(preview?.origin ?? "", { renderer: "webgl2" });
	});

	afterAll(() => {
		widened.close();
	});

	/** A product, scalar as it stands, that fills one component of the picture's colour. */
	function project(): string {
		const node = (id: string, type: string, data: object, x: number, y: number) => ({
			id,
			type,
			data,
			position: { x, y },
		});
		const link = (
			source: string,
			sourceHandle: string,
			target: string,
			targetHandle: string,
		) => ({
			id: `${source}-${target}`,
			source,
			sourceHandle,
			target,
			targetHandle,
		});
		const declared = (type: string, values: Record<string, number>) => ({
			types: { declare: type },
			values,
		});
		return JSON.stringify({
			definitions: {
				__root__: {
					nodes: [
						node("half", "declare", declared("f32", { x: 0.5 }), 0, 0),
						node("tint", "declare", declared("vec3f", { x: 1, y: 0, z: 1 }), 0, 260),
						node("product", "mul", {}, 320, 0),
						node("colour", "declare", declared("vec4f", { y: 0, z: 0, w: 1 }), 640, 0),
						node("out", "frag-output", {}, 960, 0),
					],
					edges: [
						link("half", "value", "product", "operands"),
						link("product", "result", "colour", "x"),
						link("colour", "value", "out", "color"),
					],
				},
			},
		});
	}

	test("keeps the picture, and says which node and input can't take it", async () => {
		const bundle = packBundle({ kind: "project", json: project(), files: [] });
		await uploadBundle(widened, Buffer.from(bundle).toString("base64"));
		// Half as red as it gets.
		await waitForPicture(
			widened,
			`(([r, g, b]) => r > 0 && r < 255 && g === 0 && b === 0)(${CENTRE_PIXEL}.split(",").map(Number))`,
			"the loaded project's picture",
		);
		const before = await evaluateJson<string>(widened, `JSON.stringify(${CENTRE_PIXEL})`);
		await takeConsoleErrors(widened);

		const from = await centerOf(widened, `${NODE}[data-id="tint"] .svelte-flow__handle.source`);
		const to = await centerOf(
			widened,
			`${NODE}[data-id="product"] .svelte-flow__handle.target`,
		);
		await drag(widened, from, to);
		await waitFor(widened, `document.querySelector(${JSON.stringify(ALERT)})`, "the reason");
		const reason = await evaluateJson<string>(
			widened,
			`JSON.stringify(document.querySelector(${JSON.stringify(ALERT)}).textContent)`,
		);
		expect(reason).toContain('input "x" takes f32, not vec3f');
		await waitFor(
			widened,
			`[...document.querySelectorAll(${JSON.stringify(`${EDGE} title`)})].some((t) => t.textContent.includes("takes f32, not vec3f"))`,
			"the link marked",
		);
		await settleFrames(widened);
		expect(await evaluateJson<string>(widened, `JSON.stringify(${CENTRE_PIXEL})`)).toBe(before);

		await widened.click(".svelte-flow__pane");
		await widened.press("Z", {
			modifiers: [SHORTCUT],
		});
		await waitFor(
			widened,
			`!document.querySelector(${JSON.stringify(ALERT)})`,
			"the reason gone",
		);
		expect(await evaluateJson<string>(widened, `JSON.stringify(${CENTRE_PIXEL})`)).toBe(before);
	});
});

/** A curve's handle scrubbed away and back draws what the curve drew before. */
describe("a curve's handle scrubbed there and back", () => {
	const PREVIEW = '[aria-label="Preview"]';
	const CURVE = `${NODE}[data-id="curve"] svg[role='application']`;
	const CENTRE_PIXEL = `(() => {
		const canvas = document.querySelector(${JSON.stringify(`${PREVIEW} canvas`)});
		const { data } = canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
		return [...data].join(",");
	})()`;

	let scrubbed: Bun.WebView;

	beforeAll(async () => {
		scrubbed = await openEditor(preview?.origin ?? "", { renderer: "webgl2" });
	});

	afterAll(() => {
		scrubbed.close();
	});

	/** The pixel's x through a curve, as the colour's red. */
	function project(): string {
		const node = (id: string, type: string, data: object, x: number, y: number) => ({
			id,
			type,
			data,
			position: { x, y },
		});
		const link = (
			source: string,
			sourceHandle: string,
			target: string,
			targetHandle: string,
		) => ({
			id: `${source}-${target}`,
			source,
			sourceHandle,
			target,
			targetHandle,
		});
		return JSON.stringify({
			definitions: {
				__root__: {
					nodes: [
						node("uv", "uv", {}, 0, 0),
						node("split", "separate-vector", {}, 240, 0),
						node("curve", "curve", {}, 480, 0),
						node(
							"colour",
							"declare",
							{ types: { declare: "vec4f" }, values: { y: 0, z: 0, w: 1 } },
							900,
							0,
						),
						node("out", "frag-output", {}, 1160, 0),
					],
					edges: [
						link("uv", "uv", "split", "v"),
						link("split", "x", "curve", "value"),
						link("curve", "result", "colour", "x"),
						link("colour", "value", "out", "color"),
					],
				},
			},
		});
	}

	const pixel = () => evaluateJson<string>(scrubbed, `JSON.stringify(${CENTRE_PIXEL})`);

	test("draws the preview as it was, as a curve set afresh does", async () => {
		const bundle = packBundle({ kind: "project", json: project(), files: [] });
		await uploadBundle(scrubbed, Buffer.from(bundle).toString("base64"));
		await waitFor(scrubbed, `document.querySelector(${JSON.stringify(CURVE)})`, "the curve");
		// Red alone: the picture of the project open before stays up until this one's is drawn.
		await waitForPicture(
			scrubbed,
			`/^[1-9]\\d*,0,0,255$/.test(${CENTRE_PIXEL})`,
			"the curve's picture",
		);
		await settleFrames(scrubbed);
		const before = await pixel();
		await takeConsoleErrors(scrubbed);

		// Selecting the first point shows its handles.
		const start = await centerOf(scrubbed, `${CURVE} circle.stroke-card`);
		await drag(scrubbed, start, start, 1);
		const HANDLE = `${CURVE} circle.stroke-primary`;
		const handle = await centerOf(scrubbed, HANDLE);
		await drag(scrubbed, handle, { x: handle.x, y: handle.y - 40 }, 1);
		await waitForPicture(
			scrubbed,
			`${CENTRE_PIXEL} !== ${JSON.stringify(before)}`,
			"the bent curve",
		);
		const bent = await pixel();

		const moved = await centerOf(scrubbed, HANDLE);
		await drag(scrubbed, moved, { x: moved.x, y: moved.y + 40 }, 1);
		await settleFrames(scrubbed);
		expect(await pixel()).toBe(before);

		// And once more away and back, as a drag over round steps returns to a curve it had.
		const again = await centerOf(scrubbed, HANDLE);
		await drag(scrubbed, again, { x: again.x, y: again.y - 40 }, 1);
		await waitForPicture(
			scrubbed,
			`${CENTRE_PIXEL} === ${JSON.stringify(bent)}`,
			"the bent curve again",
		);
		expect(await takeConsoleErrors(scrubbed)).toEqual([]);
	});
});

/** A number edited keeps its value through an edit elsewhere that makes the shader again. */
describe("a number edited, then a link made again", () => {
	const PREVIEW = '[aria-label="Preview"]';
	const CENTRE_PIXEL = `(() => {
		const canvas = document.querySelector(${JSON.stringify(`${PREVIEW} canvas`)});
		const { data } = canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
		return [...data].join(",");
	})()`;
	const NUMBER = `${NODE}[data-id="power"] input[aria-label='Numeric value']`;

	let edited: Bun.WebView;

	beforeAll(async () => {
		edited = await openEditor(preview?.origin ?? "", { renderer: "webgl2" });
	});

	afterAll(() => {
		edited.close();
	});

	/** The pixel's x raised to a power, as the colour's red. */
	function project(): string {
		const node = (id: string, type: string, data: object, x: number, y: number) => ({
			id,
			type,
			data,
			position: { x, y },
		});
		const link = (
			source: string,
			sourceHandle: string,
			target: string,
			targetHandle: string,
		) => ({
			id: `${source}-${target}`,
			source,
			sourceHandle,
			target,
			targetHandle,
		});
		return JSON.stringify({
			definitions: {
				__root__: {
					nodes: [
						node("uv", "uv", {}, 0, 0),
						node("split", "separate-vector", {}, 220, 0),
						node("power", "pow", { values: { e2: 1 } }, 520, 0),
						node(
							"colour",
							"declare",
							{ types: { declare: "vec4f" }, values: { y: 0, z: 0, w: 1 } },
							900,
							0,
						),
						node("out", "frag-output", {}, 1160, 0),
					],
					edges: [
						link("uv", "uv", "split", "v"),
						link("split", "x", "power", "e1"),
						link("power", "result", "colour", "x"),
						link("colour", "value", "out", "color"),
					],
				},
			},
		});
	}

	const pixel = () => evaluateJson<string>(edited, `JSON.stringify(${CENTRE_PIXEL})`);

	test("draws the edited number after a link is made again", async () => {
		const bundle = packBundle({ kind: "project", json: project(), files: [] });
		await uploadBundle(edited, Buffer.from(bundle).toString("base64"));
		await waitFor(edited, `document.querySelector(${JSON.stringify(NUMBER)})`, "the power");
		// Red alone: the picture of the project open before stays up until this one's is drawn.
		await waitForPicture(
			edited,
			`/^[1-9]\\d*,0,0,255$/.test(${CENTRE_PIXEL})`,
			"the power's picture",
		);
		await settleFrames(edited);
		const before = await pixel();
		await takeConsoleErrors(edited);

		await edited.click(NUMBER);
		await edited.evaluate(`document.querySelector(${JSON.stringify(NUMBER)}).select()`);
		await edited.type("3");
		await edited.press("Tab");
		await waitForPicture(
			edited,
			`${CENTRE_PIXEL} !== ${JSON.stringify(before)}`,
			"the edited number",
		);
		const after = await pixel();

		// The same link made again, which makes the shader from the one before.
		const from = await centerOf(edited, `${NODE}[data-id="split"] .svelte-flow__handle.source`);
		const to = await centerOf(edited, `${NODE}[data-id="power"] .svelte-flow__handle.target`);
		await drag(edited, from, to);
		await settleFrames(edited);
		await settleFrames(edited);
		expect(await pixel()).toBe(after);
		expect(await takeConsoleErrors(edited)).toEqual([]);
	});
});
