/**
 * The controls of recordings in the editor, driven as a person would: the Record button and Escape
 * in the Timeline, the Live inputs menu, a recording's rename, delete and undo in the Assets
 * panel, and the choice of live inputs in the video export. What a recording holds frame by frame
 * is `recording.ui.ts`'s. The project reads the Cursor only, so no camera is opened.
 *
 * With `RECORDING_SHOTS=<folder>` the test also saves the screenshots it takes there, for a look.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import { type GraphProject, packBundle } from "$core";

import {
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
} from "./harness";

setDefaultTimeout(180_000);

const ROOT = join(import.meta.dir, "../../..");
const SHOTS = process.env.RECORDING_SHOTS;
const RECORD = '[title="Record live values"]';
const STOP = '[title="Stop recording (Escape)"]';
/** A button of the Timeline or the export that shows `text` at its start. */
const buttonText = (text: string) =>
	`[...document.querySelectorAll('button')].some((b) => (b.textContent ?? '').trim().startsWith(${JSON.stringify(text)}))`;
/** A text element of the page that is exactly `text`. */
const exactly = (text: string) =>
	`[...document.querySelectorAll('span')].some((s) => s.textContent === ${JSON.stringify(text)})`;

let preview: Preview;
let editor: Bun.WebView;

async function shot(name: string) {
	if (!SHOTS) return;
	mkdirSync(SHOTS, { recursive: true });
	const png = await editor.screenshot({ encoding: "base64" });
	writeFileSync(join(SHOTS, `${name}.png`), Buffer.from(png, "base64"));
}

/** Clicks the first element matching `selector`, where a person would. */
async function click(selector: string) {
	const at = await settledCenterOf(editor, selector);
	await editor.click(at.x, at.y);
}

async function upload(made: GraphProject) {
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

/**
 * Makes the node graph's area the Assets one: the second editor type menu, the graph's (the
 * preview's comes first). The Assets area shows an Import button.
 */
async function showAssets() {
	const at = await evaluateJson<{ x: number; y: number }>(
		editor,
		`JSON.stringify((() => { const r = document.querySelectorAll('[title="Editor type"]')[1].getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })())`,
	);
	await editor.click(at.x, at.y);
	await clickText(editor, '[role="menuitem"]', "Assets");
	await waitFor(editor, buttonText("Import"), "the Assets area");
}

/** The cursor fixture: a project reading the Cursor. */
async function cursorProject(): Promise<GraphProject> {
	return JSON.parse(
		await Bun.file(join(ROOT, "fixtures/gpu/cursor-live/project.json")).text(),
	) as GraphProject;
}

/** The context menu of the Assets tile whose name is `name`, opened by a right click on it. */
async function contextMenuOf(name: string) {
	const at = await settledCenterOf(editor, "span", { text: name });
	await editor.click(at.x, at.y, { button: "right" });
	await waitFor(
		editor,
		`[...document.querySelectorAll('[role="menuitem"]')].some((m) => (m.textContent ?? '').trim().startsWith("Rename"))`,
		"the recording's menu",
	);
}

beforeAll(async () => {
	preview = await startPreview();
	editor = await openEditor(preview.origin);
});

afterAll(async () => {
	editor.close();
	await preview.stop();
});

describe("recording controls", () => {
	test("the controls are shown for a project that reads live values", async () => {
		// The editor's first project reads no live values, so no control is there.
		expect(
			await evaluateJson<boolean>(
				editor,
				`JSON.stringify(!!document.querySelector(${JSON.stringify(RECORD)}))`,
			),
		).toBe(false);
		await upload(await cursorProject());
		await waitFor(
			editor,
			`!!document.querySelector(${JSON.stringify(RECORD)})`,
			"the Record button",
		);
		await waitFor(editor, buttonText("Live inputs: Live"), "the Live inputs menu");
		await showAssets();
		await shot("timeline-idle");
	});

	test("Record starts the project and Escape stops it: the recording is listed and picked as the live inputs", async () => {
		await click(RECORD);
		await waitFor(
			editor,
			`!!document.querySelector(${JSON.stringify(STOP)})`,
			"the stop button",
		);
		await waitFor(
			editor,
			`(document.querySelector('[data-recording-time]')?.textContent ?? '').trim() > '0:00.20'`,
			"a stretch recorded",
		);
		await shot("timeline-recording");
		await editor.press("Escape");
		await waitFor(
			editor,
			`!document.querySelector(${JSON.stringify(STOP)}) && !!document.querySelector(${JSON.stringify(RECORD)})`,
			"the Record button back",
		);
		await waitFor(editor, buttonText("Live inputs: Recording 1"), "the recording picked");
		await waitFor(
			editor,
			`[...document.querySelectorAll('span')].some((s) => /^0:\\d\\d · Cursor$/.test(s.textContent ?? ''))`,
			"the recording listed with what it holds",
		);
		await shot("timeline-playing");
	});

	test("the Live inputs menu picks the live values or a recording", async () => {
		await clickText(editor, "button", "Live inputs");
		await waitFor(
			editor,
			`[...document.querySelectorAll('[role="menuitemcheckbox"]')].length === 2`,
			"the Live and Recording 1 items",
		);
		await clickText(editor, '[role="menuitemcheckbox"]', "Live");
		await waitFor(editor, buttonText("Live inputs: Live"), "the live values picked");
		await clickText(editor, "button", "Live inputs");
		await clickText(editor, '[role="menuitemcheckbox"]', "Recording 1");
		await waitFor(editor, buttonText("Live inputs: Recording 1"), "the recording picked again");
	});

	test("a recording is renamed; deleting the one playing gives the devices back, and undo brings it back", async () => {
		// A double click on the name starts renaming it.
		const name = await settledCenterOf(editor, "span", { text: "Recording 1" });
		await editor.click(name.x, name.y, { clickCount: 2 });
		await waitFor(
			editor,
			`[...document.querySelectorAll('input')].some((i) => i.value === "Recording 1")`,
			"the name field",
		);
		await editor.press("a", { modifiers: ["Control"] });
		await editor.type("Take A");
		await editor.press("Enter");
		await waitFor(editor, buttonText("Live inputs: Take A"), "the new name in the menu");
		await waitFor(editor, exactly("Take A"), "the new name in Assets");

		await contextMenuOf("Take A");
		await clickText(editor, '[role="menuitem"]', "Delete");
		await waitFor(editor, buttonText("Live inputs: Live"), "the devices back after the delete");
		await waitFor(editor, `!${exactly("Take A")}`, "the recording gone from Assets");

		await editor.press("z", { modifiers: ["Control"] });
		await waitFor(editor, exactly("Take A"), "the recording back after undo");
		await waitFor(editor, buttonText("Live inputs: Live"), "still the live values after undo");
	});

	test("the video export chooses the live inputs, and its duration follows the recording's", async () => {
		await click('[title="Export"]');
		await clickText(editor, '[role="menuitem"]', "Export video");
		await waitFor(
			editor,
			`!!document.querySelector('[aria-label="Live inputs"]')`,
			"the live inputs choice",
		);
		const duration = () =>
			evaluateJson<string>(
				editor,
				`JSON.stringify([...document.querySelectorAll('span')].find((s) => s.textContent === 'Duration')?.parentElement?.querySelector('input')?.value ?? '')`,
			);
		expect(Number(await duration())).toBeCloseTo(5, 1);
		await clickText(editor, '[aria-label="Live inputs"]', "Default values");
		const option = await settledCenterOf(editor, '[role="option"]', { text: "Take A" });
		await editor.click(option.x, option.y);
		await waitFor(
			editor,
			`[...document.querySelectorAll('[aria-label="Live inputs"]')].some((e) => (e.textContent ?? '').includes('Take A'))`,
			"the recording chosen",
		);
		const picked = Number(await duration());
		expect(picked).toBeGreaterThan(0);
		expect(picked).toBeLessThan(5);
		await shot("export-dialog");
		await clickText(editor, '[role="dialog"] button', "Cancel");
		await waitFor(editor, `!document.querySelector('[role="dialog"]')`, "the dialog closed");
	});

	test("the video export starts with the recording the preview plays", async () => {
		await clickText(editor, "button", "Live inputs: Live");
		await clickText(editor, '[role="menuitemcheckbox"]', "Take A");
		await waitFor(editor, buttonText("Live inputs: Take A"), "the recording playing");
		await waitFor(editor, exactly("Playing"), "the recording listed as playing");
		await click('[title="Export"]');
		await clickText(editor, '[role="menuitem"]', "Export video");
		await waitFor(
			editor,
			`[...document.querySelectorAll('[aria-label="Live inputs"]')].some((e) => (e.textContent ?? '').includes('Take A'))`,
			"the recording chosen as the dialog opens",
		);
	});
});
