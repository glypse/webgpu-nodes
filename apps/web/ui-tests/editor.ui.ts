/**
 * Flows that cross the Rust/TypeScript bridge, driven in a real browser.
 *
 * Run with `bun nx run web:ui-test`, which builds the app first. Needs a
 * Chromium binary: set `BUN_CHROME_PATH` to one. The tests share one editor
 * page and undo their edits, so the graph is back to its saved state for the
 * next test (see `openEditor`).
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";

import {
	centerOf,
	countNodes,
	drag,
	evaluateJson,
	openEditor,
	settleFrames,
	startPreview,
	takeConsoleErrors,
	waitFor,
} from "./harness";

// A browser start and the editor's first render take longer than Bun's 5 s default.
setDefaultTimeout(60_000);

const ADD_SEARCH = 'input[placeholder="Search nodes…"]';
const BREADCRUMB_ROOT = 'nav[aria-label="breadcrumb"] li:first-child button';
const EXIT_GROUP = 'button[title="Exit group (Esc)"]';
const GROUP = ".svelte-flow__node-node-group";
const SIN = ".svelte-flow__node-sin";
const EDGE = ".svelte-flow__edge";

let preview: Awaited<ReturnType<typeof startPreview>>;
let view: Bun.WebView;

beforeAll(async () => {
	preview = await startPreview();
	view = await openEditor(preview.origin);
});

afterAll(() => {
	view.close();
	preview.stop();
});

/** Discards the errors earlier tests left behind. */
async function startTest() {
	await takeConsoleErrors(view);
}

async function expectNoErrors() {
	expect(await takeConsoleErrors(view)).toEqual([]);
}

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
	const rect = await evaluateJson<{ left: number; top: number; height: number }>(
		view,
		`JSON.stringify(document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect())`,
	);
	await view.click(rect.left + 3, rect.top + rect.height / 2);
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

async function enterGroupWithButton() {
	await view.click(`${GROUP} button[title='Enter node group']`);
	await waitFor(view, `document.querySelector(${JSON.stringify(EXIT_GROUP)})`, "the group view");
}

async function leaveByBreadcrumb() {
	await view.click(BREADCRUMB_ROOT);
	await waitFor(view, `!document.querySelector(${JSON.stringify(EXIT_GROUP)})`, "the root graph");
}

describe("editor bridge flows", () => {
	test("loads the project and renders its nodes", async () => {
		await startTest();
		expect(await countNodes(view, ".svelte-flow__node-layout-frame")).toBeGreaterThan(0);
		expect(await countNodes(view, ".svelte-flow__node-declare")).toBeGreaterThan(0);
		await expectNoErrors();
	});

	test("enters a node group with its button and leaves it by the breadcrumb", async () => {
		await startTest();
		await enterGroupWithButton();
		await leaveByBreadcrumb();
		await expectNoErrors();
	});

	test("enters a selected node group with Enter and leaves it by the breadcrumb", async () => {
		await startTest();
		await selectNode(GROUP);

		await view.press("Enter");
		await waitFor(
			view,
			`document.querySelector(${JSON.stringify(EXIT_GROUP)})`,
			"the group view",
		);
		await leaveByBreadcrumb();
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

	test("connects two nodes by dragging from an output to an input", async () => {
		await startTest();
		const ids = `JSON.stringify([...document.querySelectorAll(${JSON.stringify(SIN)})].map((n) => n.dataset.id))`;
		const existing = new Set(await evaluateJson<string[]>(view, ids));
		const sins = await addNode("sin", SIN);
		const added = (await evaluateJson<string[]>(view, ids)).find((id) => !existing.has(id));
		expect(added).toBeDefined();
		const before = await countNodes(view, EDGE);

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
			`.svelte-flow__node[data-id="${String(added)}"] .svelte-flow__handle.target`,
		);
		await drag(view, from, to);
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(EDGE)}).length === ${String(before + 1)}`,
			"the new link",
		);
		await expectNoErrors();

		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(EDGE)}).length === ${String(before)}`,
			"the link undone",
		);
		await undo();
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(sins)}`,
			"the node undone",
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
