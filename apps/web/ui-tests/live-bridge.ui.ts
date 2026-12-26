/**
 * The live bridge, end to end: the real `webgpu-nodes-mcp` server, spoken to
 * over stdio as an agent would, and the editor page it connects to.
 *
 * Run with `bun ./ui-tests/live-bridge.ui.ts` from apps/web after `web:build`.
 * The server is built with cargo first, into `CARGO_TARGET_DIR` or the
 * workspace's default target directory.
 */
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { join } from "node:path";

import { executable } from "$core/host";

import {
	countNodes,
	drag,
	evaluateJson,
	openEditor,
	type Preview,
	startPreview,
	takeConsoleErrors,
	waitFor,
	waitForJson,
} from "./harness";

// A cargo build, a browser start and the editor's first render take longer than Bun's 5 s default.
setDefaultTimeout(180_000);

const CORE = join(import.meta.dir, "../../../packages/core");
const TARGET = process.env.CARGO_TARGET_DIR ?? join(CORE, "target");
const SERVER = join(TARGET, "debug", executable("webgpu-nodes-mcp"));

const SIN = ".svelte-flow__node-sin";
const ADD_SEARCH = 'input[placeholder="Search nodes…"]';
const DIALOG = '[role="dialog"]';
const PROTOCOL = "2025-11-25";

type JsonRpc = { id?: number; result?: unknown; error?: { message: string } };

/**
 * A minimal MCP client over the server's stdio: newline-delimited JSON-RPC,
 * enough for the handshake and tool calls.
 */
class McpStdio {
	private nextId = 1;
	private readonly waiting = new Map<number, (message: JsonRpc) => void>();
	private readonly reading: Promise<void>;

	constructor(private readonly child: Bun.Subprocess<"pipe", "pipe", "pipe">) {
		this.reading = this.read();
	}

	/** One message per line from the server's stdout, answering the requests waiting for it. */
	private async read(): Promise<void> {
		const decoder = new TextDecoder();
		let buffer = "";
		for await (const chunk of this.child.stdout) {
			buffer += decoder.decode(chunk, { stream: true });
			let end = buffer.indexOf("\n");
			while (end !== -1) {
				const line = buffer.slice(0, end).trim();
				buffer = buffer.slice(end + 1);
				if (line !== "") this.dispatch(JSON.parse(line) as JsonRpc);
				end = buffer.indexOf("\n");
			}
		}
	}

	private dispatch(message: JsonRpc): void {
		if (message.id === undefined) return;
		this.waiting.get(message.id)?.(message);
		this.waiting.delete(message.id);
	}

	private write(message: Record<string, unknown>): void {
		void this.child.stdin.write(`${JSON.stringify(message)}\n`);
		void this.child.stdin.flush();
	}

	private request(method: string, params: Record<string, unknown>): Promise<JsonRpc> {
		const id = this.nextId++;
		const answer = new Promise<JsonRpc>((resolve) => this.waiting.set(id, resolve));
		this.write({ jsonrpc: "2.0", id, method, params });
		return answer;
	}

	async initialize(): Promise<void> {
		const reply = await this.request("initialize", {
			protocolVersion: PROTOCOL,
			capabilities: {},
			clientInfo: { name: "live-bridge-ui-test", version: "0.0.0" },
		});
		if (reply.error) throw new Error(`initialize failed: ${reply.error.message}`);
		this.write({ jsonrpc: "2.0", method: "notifications/initialized" });
	}

	/** Calls a tool and returns its text. Throws with the server's text when the tool failed. */
	async call(name: string, args: Record<string, unknown> = {}): Promise<string> {
		const reply = await this.request("tools/call", { name, arguments: args });
		if (reply.error) throw new Error(`${name}: ${reply.error.message}`);
		const result = reply.result as {
			isError?: boolean;
			content: { type: string; text?: string }[];
		};
		const text = result.content
			.map((block) => (block.type === "text" ? (block.text ?? "") : ""))
			.join("\n");
		if (result.isError) throw new Error(`${name} failed: ${text}`);
		return text;
	}

	async stop(): Promise<void> {
		void this.child.stdin.end();
		this.child.kill();
		await this.child.exited;
		await this.reading.catch(() => undefined);
	}
}

/** A free localhost port, as the harness finds one for its preview. */
async function freePort(): Promise<number> {
	const probe = Bun.serve({ port: 0, fetch: () => new Response("") });
	const port = probe.port;
	await probe.stop(true);
	if (port === undefined) throw new Error("the probe server has no port");
	return port;
}

/** Builds the server binary; cargo does nothing when it is current. */
async function buildServer(): Promise<void> {
	const build = Bun.spawn(["cargo", "build", "-p", "mcp-server"], {
		cwd: CORE,
		env: { ...process.env, CARGO_TARGET_DIR: TARGET },
		stdout: "pipe",
		stderr: "pipe",
	});
	const [code, stderr] = await Promise.all([build.exited, new Response(build.stderr).text()]);
	if (code !== 0) throw new Error(`cargo build -p mcp-server failed:\n${stderr}`);
}

/** Sets an input's value the way a user's typing does, so the editor's binding sees it. */
async function typeInto(view: Bun.WebView, selector: string, value: string): Promise<void> {
	await view.evaluate(`(() => {
		const el = document.querySelector(${JSON.stringify(selector)});
		if (!el) throw new Error("no input matches " + ${JSON.stringify(selector)});
		const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
		setValue.call(el, ${JSON.stringify(value)});
		el.dispatchEvent(new Event("input", { bubbles: true }));
	})()`);
}

/** Clicks the first element of `selector` whose text starts with `text`, once drawn. */
async function clickText(view: Bun.WebView, selector: string, text: string): Promise<void> {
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

/** Opens the File menu and clicks `item` in it. Menus mount after the click that opens them. */
async function fileMenu(view: Bun.WebView, item: string): Promise<void> {
	const shown = `[...document.querySelectorAll('[role="menuitem"]')].some((e) => (e.textContent ?? "").trim().startsWith(${JSON.stringify(item)}))`;
	for (let attempt = 1; ; attempt++) {
		await clickText(view, '[role="menubar"] button', "File");
		try {
			await waitFor(view, shown, `"${item}" in the File menu`, 5_000);
			break;
		} catch (error) {
			if (attempt === 3) throw error;
			await view.press("Escape");
		}
	}
	await clickText(view, '[role="menuitem"]', item);
}

/** The pairing code, from the server's `live_status`. */
function codeIn(status: string): string {
	const match = /pairing code: ([A-HJ-NP-Z2-9]{8})/.exec(status);
	if (!match?.[1]) throw new Error(`no pairing code in live_status:\n${status}`);
	return match[1];
}

let preview: Preview | undefined;
/** The port the server's bridge listens on. */
let livePort = 0;
let server: Bun.Subprocess<"pipe", "pipe", "pipe"> | undefined;
let mcp: McpStdio | undefined;
let view: Bun.WebView | undefined;

beforeAll(async () => {
	await buildServer();
	preview = await startPreview();
	livePort = await freePort();
	server = Bun.spawn(
		[SERVER, "--live-port", String(livePort), "--allow-origin", preview.origin],
		{
			stdin: "pipe",
			stdout: "pipe",
			stderr: "pipe",
		},
	);
	mcp = new McpStdio(server);
	await mcp.initialize();
	view = await openEditor(preview.origin);
});

afterAll(async () => {
	await mcp?.stop();
	await preview?.stop();
	view?.close();
});

describe("the live bridge", () => {
	test("an agent connects with the code, its edit lands in the editor, and undo removes it", async () => {
		if (!mcp || !view) throw new Error("the setup didn't finish");
		const code = codeIn(await mcp.call("live_status"));

		// The user connects from the editor, with the code the agent was given.
		await fileMenu(view, "Connect an agent");
		await waitFor(
			view,
			`document.querySelector(${JSON.stringify(DIALOG)}) !== null`,
			"the connect dialog",
		);
		await typeInto(view, `${DIALOG} input[type="number"]`, String(livePort));
		await typeInto(view, `${DIALOG} input:not([type="number"])`, code);
		await view.evaluate(
			`document.querySelector(${JSON.stringify(`${DIALOG} button[type="submit"]`)}).click()`,
		);
		await waitFor(
			view,
			`document.querySelector('${DIALOG} [role="status"]')?.textContent.includes("Connected to")`,
			"the editor to connect",
		);
		expect(await mcp.call("live_status")).toContain("page: attached");

		// The agent's edit: the editor shows the node, and it is one undo step.
		const before = await countNodes(view, SIN);
		await mcp.call("graph_apply", {
			commands: [{ kind: "addNode", args: { nodeType: "sin", position: { x: 0, y: 0 } } }],
		});
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(before + 1)}`,
			"the agent's node",
		);

		// Ctrl+Z on the page (the keys the editor's own handler reads) takes the batch back.
		await view.evaluate(
			`document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "z", ctrlKey: true, bubbles: true }))`,
		);
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(before)}`,
			"undo to remove the node",
		);

		// Moving a node is an edit the agent hears of too: its next call says the project changed. The
		// user adds a node where the pane shows it, then drags it. The undo's `changed` waits out the
		// bridge's quiet time first, so it isn't taken for the move.
		const pane = await evaluateJson<{ left: number; top: number; width: number }>(
			view,
			`JSON.stringify(document.querySelector(".svelte-flow__pane").getBoundingClientRect())`,
		);
		const shown = await countNodes(view, SIN);
		// The connect dialog is still open, and a click on the pane would only dismiss it, leaving
		// the focus on the menu button the dialog was opened from.
		await view.press("Escape");
		await waitFor(
			view,
			`document.querySelector(${JSON.stringify(DIALOG)}) === null`,
			"the connect dialog to close",
		);
		await view.click(pane.left + pane.width * 0.5, pane.top + 160);
		await waitFor(
			view,
			`document.activeElement?.contains(document.querySelector(".svelte-flow__pane")) ?? false`,
			"the pane to have the focus",
		);
		await view.press("A", { modifiers: ["Shift"] });
		await waitFor(
			view,
			`document.querySelector(${JSON.stringify(ADD_SEARCH)}) !== null`,
			"the add menu",
		);
		await view.click(ADD_SEARCH);
		await view.type("sin");
		await view.press("Enter");
		await waitFor(
			view,
			`document.querySelectorAll(${JSON.stringify(SIN)}).length === ${String(shown + 1)}`,
			"the user's node",
		);
		await new Promise((done) => setTimeout(done, 1000));
		await mcp.call("live_status");
		const from = await evaluateJson<{ x: number; y: number }>(
			view,
			`JSON.stringify((() => { const r = document.querySelector(${JSON.stringify(SIN)}).getBoundingClientRect(); return { x: r.left + 3, y: r.top + r.height / 2 }; })())`,
		);
		const placeOf = (page: Bun.WebView) =>
			page.evaluate(`document.querySelector(${JSON.stringify(SIN)}).style.transform`);
		const placed = await placeOf(view);
		await drag(view, from, { x: from.x + 120, y: from.y + 60 });
		expect(await placeOf(view)).not.toBe(placed);
		let notice = "";
		for (let i = 0; i < 50 && !notice.includes("changed in the editor"); i++) {
			await new Promise((done) => setTimeout(done, 100));
			notice = await mcp.call("live_status");
		}
		expect(notice).toContain("changed in the editor");

		// The indicator shows the agent is connected; its Disconnect ends the connection.
		await view.press("Escape");
		await waitFor(
			view,
			`document.body.textContent.includes("An agent is connected")`,
			"the connected indicator",
		);
		await view.evaluate(
			`[...document.querySelector('[role="menubar"]').querySelectorAll("button")].find((b) => b.textContent.trim() === "Disconnect").click()`,
		);
		await waitFor(
			view,
			`!document.body.textContent.includes("An agent is connected")`,
			"the indicator to clear",
		);
		expect(await mcp.call("live_status")).toContain("page: not attached");

		const errors = await takeConsoleErrors(view);
		expect(errors).toEqual([]);
	});

	test("a connection to a port nothing answers says so, and the dialog stays usable", async () => {
		// A page of its own, so the attached page of the test above is not disturbed.
		const page = await openEditor(preview?.origin ?? "");
		try {
			const port = await freePort();
			await fileMenu(page, "Connect an agent");
			await waitFor(
				page,
				`document.querySelector(${JSON.stringify(DIALOG)}) !== null`,
				"the connect dialog",
			);
			await typeInto(page, `${DIALOG} input[type="number"]`, String(port));
			await typeInto(page, `${DIALOG} input:not([type="number"])`, "AAAAAAAA");
			await page.evaluate(
				`document.querySelector(${JSON.stringify(`${DIALOG} button[type="submit"]`)}).click()`,
			);
			const message = `Nothing answered on 127.0.0.1:${String(port)}. Ask the agent to call live_status, then connect again.`;
			await waitFor(
				page,
				`document.querySelector(${JSON.stringify(DIALOG)}).textContent.includes(${JSON.stringify(message)})`,
				"the dialog to say nothing answered",
			);
			expect(
				await page.evaluate(
					`document.querySelector(${JSON.stringify(`${DIALOG} button[type="submit"]`)}) !== null`,
				),
			).toBe(true);
		} finally {
			page.close();
		}
	});
});
