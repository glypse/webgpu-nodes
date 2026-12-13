import { describe, expect, test } from "bun:test";

import * as Comlink from "comlink";

import { type CheckerWorker, createCheckerWorker } from "./checker";
import { GROUPS_TYPES, LIB_FILES } from "./checker-sources.generated";
import { SCRIPT_PATH } from "./protocol";

/**
 * A pair of message endpoints that deliver to each other, standing in for a
 * worker's `postMessage`. Comlink talks through them as it does through a worker.
 */
function fakeTransport() {
	const a = new EventTarget();
	const b = new EventTarget();
	const endpoint = (inbox: EventTarget, outbox: EventTarget) => ({
		postMessage(message: unknown) {
			queueMicrotask(() =>
				outbox.dispatchEvent(new MessageEvent("message", { data: message })),
			);
		},
		addEventListener(type: string, listener: EventListenerOrEventListenerObject) {
			inbox.addEventListener(type, listener);
		},
		removeEventListener(type: string, listener: EventListenerOrEventListenerObject) {
			inbox.removeEventListener(type, listener);
		},
	});
	return { host: endpoint(a, b), client: endpoint(b, a) };
}

const SOURCE = `import { defineGroup, types } from "@webgpu-nodes/groups";
export default defineGroup({ id: "g", label: "G", category: "vector" }, (g) => {
	const v = g.input("v", { type: types.f32, label: "V" });
	g.output("o", v, { type: types.f32, label: "O" });
});
`;

describe("the checker's worker interface, over a fake transport", () => {
	const { host, client } = fakeTransport();
	Comlink.expose(createCheckerWorker({ libs: LIB_FILES, groups: GROUPS_TYPES }), host);
	const remote = Comlink.wrap<CheckerWorker>(client);

	test("update then check reports nothing for a valid script", async () => {
		await remote.initialize();
		await remote.updateFile({ path: SCRIPT_PATH, code: SOURCE });
		expect(await remote.getLints({ path: SCRIPT_PATH, diagnosticCodesToIgnore: [] })).toEqual(
			[],
		);
	});

	test("a type error comes back as a diagnostic", async () => {
		await remote.updateFile({ path: SCRIPT_PATH, code: "const n: number = 'x';" });
		const problems = await remote.getLints({ path: SCRIPT_PATH, diagnosticCodesToIgnore: [] });
		expect(problems.length).toBeGreaterThan(0);
	});

	test("strip returns JavaScript with its source map", async () => {
		const stripped = await remote.strip("const n: number = 1;");
		if (!stripped.ok) throw new Error(stripped.error.message);
		expect(stripped.code).not.toContain("number");
		expect((JSON.parse(stripped.map) as { version: number }).version).toBe(3);
	});

	test("strip reports a syntax error at its line", async () => {
		const stripped = await remote.strip("const a = 1;\nconst = ;\n");
		expect(stripped.ok).toBe(false);
		if (stripped.ok) return;
		expect(stripped.error.line).toBe(2);
	});

	test("lint reports a rule's problem in editor offsets", async () => {
		const problems = await remote.lint("export const a = 1;\ndebugger;\n");
		const debug = problems.find((p) => p.rule?.includes("no-debugger"));
		expect(debug?.line).toBe(2);
		expect(debug?.severity).toBe("warning");
	});

	test("format returns the script in the formatter's layout", async () => {
		const formatted = await remote.format("const a:number=1\n");
		expect(formatted).toEqual({ ok: true, code: "const a: number = 1;\n" });
	});
});
