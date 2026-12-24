import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
/**
 * The code pane, driven in a real browser: it's loaded only when opened, and a
 * group written in it (group text) reaches the project, its errors show, and
 * Copy as group text copies the group's text after a save and a load.
 *
 * Run with `bun nx run web:ui-test`, which builds the app first (see `editor.ui.ts`
 * for the browser and the shared page).
 */
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";

import {
	evaluateJson,
	openEditor,
	type Preview,
	settleFrames,
	startPreview,
	takeConsoleErrors,
	waitForJson,
} from "./harness";

setDefaultTimeout(60_000);

const GROUP = ".svelte-flow__node-node-group";
const ADD_SEARCH = 'input[placeholder="Search nodes…"]';
const EDITOR_TYPE = 'button[title="Editor type"]';

/** The example from the plan: a group that sums the components of a vector. */
const COMPONENT_SUM = `// The sum of a vector's components, or of a scalar.
@category(vector)
group my-component-sum "Component Sum" {
  type T = vec3f | f32
  in vector: T "Vector"
  out sum: f32 "Sum" = match width(vector) { 1 => vector, 2 | 3 | 4 => dot(vector, 1) }
}
`;

/** The same group calling a node that doesn't exist: the pane reports it. */
const WITH_ERROR = COMPONENT_SUM.replace("dot(vector, 1)", "no_such_node(vector)");

const webRoot = join(import.meta.dir, "..");

let preview: Preview | undefined;
let view: Bun.WebView;

beforeAll(async () => {
	preview = await startPreview();
	view = await openEditor(preview.origin);
});

afterAll(async () => {
	await preview?.stop();
	view.close();
});

/**
 * Waits until `condition` holds in the page, polling inside it. The pane's
 * changes (a debounced run, a group added to the menu) don't always change
 * the DOM where `waitFor` would notice them.
 */
async function poll(condition: string, what: string, timeoutMs = 20_000) {
	const ok = await evaluateJson<boolean>(
		view,
		`JSON.stringify(await (async () => {
			const end = Date.now() + ${String(timeoutMs)};
			while (Date.now() < end) {
				if (${condition}) return true;
				await new Promise((resolve) => setTimeout(resolve, 100));
			}
			return false;
		})())`,
	);
	if (!ok) throw new Error(`timed out waiting for ${what}`);
}

/** The pane's files in the build: the ones whose text is CodeMirror, the checker or the runner. */
async function paneFiles(): Promise<string[]> {
	const found: string[] = [];
	for (const folder of ["chunks", "workers"]) {
		const dir = join(webRoot, "build/_app/immutable", folder);
		for (const name of await readdir(dir)) {
			if (!name.endsWith(".js")) continue;
			const text = await readFile(join(dir, name), "utf8");
			if (text.includes("cm-content")) found.push(name);
		}
	}
	return found;
}

/** The URLs the page has fetched since it started, by resource timing. */
async function fetchedUrls(): Promise<string[]> {
	return evaluateJson<string[]>(
		view,
		`JSON.stringify(performance.getEntriesByType("resource").map((e) => e.name))`,
	);
}

/**
 * Selects all of the pane's text and replaces it with `text`, as a paste does. The
 * click lands on the scroller's centre: the content is larger than the pane in both
 * directions, so its own centre is scrolled out of view.
 */
async function setScript(text: string) {
	const at = await evaluateJson<{ x: number; y: number }>(
		view,
		`JSON.stringify((() => {
			const rect = document.querySelector(".cm-scroller").getBoundingClientRect();
			return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
		})())`,
	);
	await view.click(at.x, at.y);
	await view.press("a", { modifiers: [await shortcutModifier()] });
	await view.evaluate(`(() => {
		const data = new DataTransfer();
		data.setData("text/plain", ${JSON.stringify(text)});
		document.querySelector(".cm-content").dispatchEvent(
			new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }),
		);
	})()`);
}

/** The platform's shortcut modifier: Cmd on a Mac, else Ctrl. */
async function shortcutModifier(): Promise<"Meta" | "Control"> {
	const mac = await evaluateJson<boolean>(
		view,
		`JSON.stringify(navigator.platform.includes("Mac"))`,
	);
	return mac ? "Meta" : "Control";
}

/** Applies the pane's text to the project, as its Apply button does: pasting only checks it. */
async function applyScript() {
	const at = await evaluateJson<{ x: number; y: number }>(
		view,
		`JSON.stringify((() => {
			const rect = document.querySelector('button[title="Apply (Ctrl/Cmd+Enter)"]').getBoundingClientRect();
			return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
		})())`,
	);
	await view.click(at.x, at.y);
}

/**
 * The pane's text, line by line, as the view draws it. The view draws only the lines
 * near its scroll position, so the pane is scrolled to the top first: the same text
 * then reads the same lines. The view may move its scroll position once it has measured
 * new lines, so the first line has to stay drawn for a while before it's read.
 */
async function scriptText(): Promise<string> {
	return evaluateJson<string>(
		view,
		`JSON.stringify(await (async () => {
			const scroller = document.querySelector(".cm-scroller");
			const numbers = () => [...document.querySelectorAll(".cm-lineNumbers .cm-gutterElement")];
			const atTop = () =>
				scroller.scrollTop === 0 &&
				numbers().some((e) => e.textContent === "1" && e.style.visibility !== "hidden");
			const deadline = performance.now() + 10_000;
			for (let still = 0; still < 10; ) {
				if (performance.now() > deadline) throw new Error("the code pane didn't stay at its top");
				if (atTop()) still++;
				else {
					still = 0;
					scroller.scrollTop = 0;
				}
				await new Promise((resolve) => setTimeout(resolve, 25));
			}
			return [...document.querySelectorAll(".cm-line")].map((line) => line.textContent).join("\\n");
		})())`,
	);
}

/** The centre of the editor-type button of the area at `index`, among the areas' buttons. */
async function editorTypeButton(index: number): Promise<{ x: number; y: number }> {
	return evaluateJson<{ x: number; y: number }>(
		view,
		`JSON.stringify((() => {
			const rect = document.querySelectorAll(${JSON.stringify(EDITOR_TYPE)})[${String(index)}].getBoundingClientRect();
			return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
		})())`,
	);
}

/**
 * Opens the editor-type menu of the area at `index`, then picks `label`. A click
 * can close an open menu instead, so the menu is opened again after Escape.
 */
async function chooseEditorInArea(index: number, label: string) {
	const listed = `[...document.querySelectorAll('[role="menuitem"]')].some((e) => (e.textContent ?? "").trim() === ${JSON.stringify(label)})`;
	for (let attempt = 1; ; attempt++) {
		const at = await editorTypeButton(index);
		await view.click(at.x, at.y);
		try {
			await poll(listed, `the "${label}" editor type`, 3_000);
			break;
		} catch (error) {
			if (attempt === 3) throw error;
			await view.press("Escape");
		}
	}
	await chooseEditor(label);
}

/**
 * Turns one of the editor's areas beside the graph into a code pane, so the graph
 * stays on screen. Returns a function that turns that area back into a timeline.
 */
async function openCodePane(): Promise<() => Promise<void>> {
	const index = await evaluateJson<number>(
		view,
		`JSON.stringify([...document.querySelectorAll(${JSON.stringify(EDITOR_TYPE)})].findIndex((button) => {
			const area = button.closest("div.absolute");
			return area !== null && !area.querySelector(".svelte-flow__pane");
		}))`,
	);
	if (index < 0)
		throw new Error("the editor has no area beside the graph to turn into a code pane");
	await chooseEditorInArea(index, "Code");
	await poll(`document.querySelector(".cm-content") !== null`, "the code pane");
	return async () => {
		await chooseEditorInArea(index, "Timeline");
	};
}

/** Picks an editor type from the open area menu. */
async function chooseEditor(label: string) {
	const rect = await waitForJson<{ left: number; top: number; width: number; height: number }>(
		view,
		`(() => {
			const item = [...document.querySelectorAll('[role="menuitem"]')].find((e) => (e.textContent ?? "").trim() === ${JSON.stringify(label)});
			return item?.getBoundingClientRect();
		})()`,
		`the "${label}" editor type`,
	);
	await view.click(rect.left + rect.width / 2, rect.top + rect.height / 2);
}

/** Opens the add menu over the canvas and searches for `search`. */
async function searchAddMenu(search: string) {
	await view.click(".svelte-flow__pane");
	await view.press("A", { modifiers: ["Shift"] });
	await view.click(ADD_SEARCH);
	await view.type(search);
}

/** The add menu's entry for the group `label` in the project's Groups section, by its text. */
const GROUP_ENTRY = (label: string) =>
	`[...document.querySelectorAll("div, button, li, [role=option], [role=menuitem]")].filter((e) =>
		(e.textContent ?? "").replace(/\\s+/g, " ").trim() === ${JSON.stringify(`${label} Groups`)} &&
		![...e.querySelectorAll("div, button, li, [role=option], [role=menuitem]")].some((c) =>
			(c.textContent ?? "").replace(/\\s+/g, " ").trim() === ${JSON.stringify(`${label} Groups`)}))`;

/**
 * Reopens the add menu and searches for `label` until the project's own group
 * with that label is listed. The menu's results are computed when it opens, and
 * the group arrives a debounced run after the script is typed, so the menu is
 * reopened until the run has landed. The library has a group of the same label,
 * so the entry is the one in the Groups section.
 */
async function waitForAddMenuEntry(label: string) {
	for (let attempt = 0; attempt < 20; attempt++) {
		await view.press("Escape");
		await searchAddMenu(label);
		const shown = await evaluateJson<boolean>(
			view,
			`JSON.stringify(await (async () => {
				const end = Date.now() + 1000;
				while (Date.now() < end) {
					if (${GROUP_ENTRY(label)}.length > 0) return true;
					await new Promise((resolve) => setTimeout(resolve, 100));
				}
				return false;
			})())`,
		);
		if (shown) return;
	}
	throw new Error(`"${label}" never reached the add menu`);
}

/** Clicks the add menu's entry for the project's group `label`. */
async function pickGroupEntry(label: string) {
	const at = await evaluateJson<{ x: number; y: number }>(
		view,
		`JSON.stringify((() => {
			const [entry] = ${GROUP_ENTRY(label)};
			const rect = entry.getBoundingClientRect();
			return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
		})())`,
	);
	await view.click(at.x, at.y);
}

/**
 * Opens a menu-bar menu and picks one of its items. The menu can take a click to
 * open, so the menu is opened again, after Escape, until its item shows.
 */
async function menuItem(menu: string, item: string) {
	const shown = `[...document.querySelectorAll('[role="menuitem"]')].some((e) => (e.textContent ?? "").trim().startsWith(${JSON.stringify(item)}))`;
	for (let attempt = 1; ; attempt++) {
		const rect = await waitForJson<{
			left: number;
			top: number;
			width: number;
			height: number;
		}>(
			view,
			`(() => {
				const button = [...document.querySelectorAll('[role="menubar"] button')].find((e) => (e.textContent ?? "").trim().startsWith(${JSON.stringify(menu)}));
				return button?.getBoundingClientRect();
			})()`,
			`the ${menu} menu`,
		);
		await view.click(rect.left + rect.width / 2, rect.top + rect.height / 2);
		try {
			await poll(shown, `"${item}" in the ${menu} menu`, 3_000);
			break;
		} catch (error) {
			if (attempt === 3) throw error;
			await view.press("Escape");
		}
	}
	const found = await waitForJson<{ left: number; top: number; width: number; height: number }>(
		view,
		`(() => {
			const el = [...document.querySelectorAll('[role="menuitem"]')].find((e) => (e.textContent ?? "").trim().startsWith(${JSON.stringify(item)}));
			return el?.getBoundingClientRect();
		})()`,
		`"${item}" in the ${menu} menu`,
	);
	await view.click(found.left + found.width / 2, found.top + found.height / 2);
}

/** File → Save, as the bundle's base64. */
async function saveBundle(): Promise<string> {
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
		HTMLAnchorElement.prototype.click = function () { name = this.download; };
	})()`);
	try {
		await menuItem("File", "Save");
		const { data } = await evaluateJson<{ data: string }>(
			view,
			`(async () => JSON.stringify(await Promise.race([
				window.__zip,
				new Promise((_, reject) => setTimeout(() => reject(new Error("timed out waiting for the zip to download")), 30_000)),
			])))()`,
		);
		return data.slice(data.indexOf(",") + 1);
	} finally {
		await view.evaluate(`(() => {
			URL.createObjectURL = window.__originals.create;
			HTMLAnchorElement.prototype.click = window.__originals.click;
		})()`);
	}
}

/** File → Upload, with the picker answering with the bundle `base64`. */
async function uploadBundle(base64: string) {
	await view.evaluate(`(() => {
		window.__picker = HTMLInputElement.prototype.click;
		HTMLInputElement.prototype.click = function () {
			if (this.type !== "file") return window.__picker.call(this);
			const bytes = Uint8Array.from(atob(${JSON.stringify(base64)}), (c) => c.charCodeAt(0));
			const transfer = new DataTransfer();
			transfer.items.add(new File([bytes], "project.zip", { type: "application/zip" }));
			this.files = transfer.files;
			this.dispatchEvent(new Event("change"));
		};
	})()`);
	try {
		await menuItem("File", "Upload");
	} finally {
		await view.evaluate(`HTMLInputElement.prototype.click = window.__picker`);
	}
}

describe("the code pane", () => {
	test("the editor's first load fetches none of the code pane's files", async () => {
		const files = await paneFiles();
		expect(files.length).toBeGreaterThan(0);
		const fetched = await fetchedUrls();
		const loaded = fetched.filter((url) => files.some((file) => url.endsWith(`/${file}`)));
		expect(loaded).toEqual([]);
		expect(await takeConsoleErrors(view)).toEqual([]);
	});

	test("a group written in a code pane reaches the add menu, and an error shows", async () => {
		const restore = await openCodePane();
		try {
			await setScript(COMPONENT_SUM);
			await applyScript();
			await waitForAddMenuEntry("Component Sum");
			await view.press("Escape");
			// The pane prints the group back once it applies, so compare with what it printed.
			const printed = await scriptText();

			await setScript(WITH_ERROR);
			await poll(`document.querySelector(".cm-lintRange-error") !== null`, "an error");
			await setScript(COMPONENT_SUM);
			await poll(
				`document.querySelector(".cm-lintRange-error") === null`,
				"the error cleared",
			);
			await applyScript();
			expect(await scriptText()).toBe(printed);
		} finally {
			await restore();
		}
		expect(await takeConsoleErrors(view)).toEqual([]);
	});

	test("opening the pane fetches no second copy of the core WebAssembly", async () => {
		const coreFetches = async () =>
			(await fetchedUrls()).filter((url) => /core_wasm_bg[^/]*\.wasm$/.test(url)).length;
		const before = await coreFetches();
		const restore = await openCodePane();
		try {
			await poll(`document.querySelector(".cm-content") !== null`, "the code pane");
			// The runner's worker gets the page's compiled core, so its run loads nothing new.
			await setScript(COMPONENT_SUM);
			await poll(`document.querySelector(".cm-lintRange-error") === null`, "a clean script");
			await applyScript();
			await waitForAddMenuEntry("Component Sum");
			await view.press("Escape");
			expect(await coreFetches()).toBe(before);
		} finally {
			await restore();
		}
		expect(await takeConsoleErrors(view)).toEqual([]);
	});

	test("the pane highlights the core's tokens, shows a diagnostic, and hovers a name's declaration", async () => {
		const restore = await openCodePane();
		try {
			await setScript(WITH_ERROR);
			await poll(`document.querySelector(".cm-lintRange-error") !== null`, "an error");
			await poll(
				`[...document.querySelectorAll(".cm-wgn-keyword")].some((e) => e.textContent === "group")`,
				"the group keyword highlighted from the core's tokens",
			);
			const at = await evaluateJson<{ x: number; y: number } | null>(
				view,
				`JSON.stringify((() => {
					// Highlighting splits a line into spans, so the name is found in the line's joined text.
					const line = [...document.querySelectorAll(".cm-line")].find((l) => (l.textContent ?? "").includes("width(vector)"));
					if (!line) return null;
					const walker = document.createTreeWalker(line, NodeFilter.SHOW_TEXT);
					const parts = [];
					let text = "";
					for (let node = walker.nextNode(); node; node = walker.nextNode()) {
						parts.push({ node, start: text.length });
						text += node.textContent ?? "";
					}
					const locate = (index) => [...parts].reverse().find((part) => part.start <= index);
					const from = text.indexOf("width(vector)") + "width(".length;
					const to = from + "vector".length;
					const first = locate(from);
					const last = locate(to - 1);
					const range = document.createRange();
					range.setStart(first.node, from - first.start);
					range.setEnd(last.node, to - last.start);
					const rect = range.getBoundingClientRect();
					return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
				})())`,
			);
			if (!at) throw new Error("the script's name isn't on screen");
			await view.evaluate(`document.querySelector(".cm-content").dispatchEvent(
				new MouseEvent("mousemove", { clientX: ${String(at.x)}, clientY: ${String(at.y)}, bubbles: true }),
			)`);
			await poll(
				`[...document.querySelectorAll(".cm-tooltip")].some((e) => (e.textContent ?? "").includes("input vector"))`,
				"the hover of vector",
			);
		} finally {
			await restore();
		}
		expect(await takeConsoleErrors(view)).toEqual([]);
	});

	test("Copy as group text copies the group's text after a save and a load", async () => {
		const original = await saveBundle();
		try {
			const restore = await openCodePane();
			await setScript(COMPONENT_SUM);
			await poll(`document.querySelector(".cm-lintRange-error") === null`, "a clean script");
			await applyScript();
			await restore();

			const groupsBefore = await evaluateJson<number>(
				view,
				`JSON.stringify(document.querySelectorAll(${JSON.stringify(GROUP)}).length)`,
			);
			await waitForAddMenuEntry("Component Sum");
			await pickGroupEntry("Component Sum");
			await poll(
				`document.querySelectorAll(${JSON.stringify(GROUP)}).length === ${String(groupsBefore + 1)}`,
				"the Component Sum node",
			);

			const project = await saveBundle();
			await uploadBundle(project);
			// The graph re-renders after the load; let it settle before its buttons are clicked.
			await settleFrames(view);
			// The graph has other groups, so the button is the added node's, found by its label.
			const copyButton = `[...document.querySelectorAll(${JSON.stringify(GROUP)})].find((node) => (node.textContent ?? "").includes("Component Sum"))?.querySelector("button[title='Copy as group text']")`;
			await poll(`${copyButton} != null`, "the group's Copy as group text button");
			const at = await evaluateJson<{ x: number; y: number }>(
				view,
				`JSON.stringify((() => {
					const rect = (${copyButton}).getBoundingClientRect();
					return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
				})())`,
			);
			await view.evaluate(`(() => {
				window.__copied = undefined;
				Object.defineProperty(navigator, "clipboard", {
					configurable: true,
					value: { writeText: async (text) => { window.__copied = text; } },
				});
			})()`);
			await view.click(at.x, at.y);
			await poll(`window.__copied !== undefined`, "the copied group text");
			const copied = await evaluateJson<string>(view, `JSON.stringify(window.__copied)`);
			expect(copied).toContain("group my-component-sum");
			await restore();
		} finally {
			await uploadBundle(original);
		}
		expect(await takeConsoleErrors(view)).toEqual([]);
	});
});
