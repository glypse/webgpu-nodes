import { describe, expect, test } from "bun:test";

import { initCore } from "./init";
import { GraphModel } from "./model";
import { defaultScene } from "./static";

await initCore();

function freshModel(): GraphModel {
	return new GraphModel(structuredClone(defaultScene));
}

describe("group text", () => {
	test("check reports each error's line and column and changes nothing", () => {
		const model = freshModel();
		const before = model.historyCounts.undo;
		const check = model.groupTextCheck(
			"let k = time().seconds\nfrag_output(colr = k)\nlet j = bogus_node()",
			[],
		);

		expect(check.errors.map((e) => [e.line, e.column, e.code])).toEqual([
			[2, 13, "unknown-socket"],
			[3, 9, "unknown-node"],
		]);
		expect(check.notes).toEqual([]);
		expect(model.historyCounts.undo).toBe(before);
	});

	test("apply is one undo step and reports what it changed", () => {
		const model = freshModel();
		const before = model.historyCounts.undo;
		const answer = model.groupTextApply("let k = time().seconds\nfrag_output(color = k)", []);

		expect(answer.ok).toBe(true);
		if (!answer.ok) return;
		expect(answer.report.added.length + answer.report.changed.length).toBeGreaterThan(0);
		expect(model.historyCounts.undo).toBe(before + 1);
		const printed = model.query({ kind: "documentAsText", args: {} }) as { text: string };
		expect(printed.text).toContain("k = time");
	});

	test("a text with an error applies nothing", () => {
		const model = freshModel();
		const nodes = model.root.nodes.length;
		const undo = model.historyCounts.undo;
		const answer = model.groupTextApply("let k = time().seconds\nbogus_node()", []);

		expect(answer.ok).toBe(false);
		if (answer.ok) return;
		expect(answer.errors.map((e) => e.code)).toEqual(["unknown-node"]);
		expect(model.root.nodes.length).toBe(nodes);
		expect(model.historyCounts.undo).toBe(undo);
	});

	test("completions offer sockets inside a call and variants after an enum socket", () => {
		const model = freshModel();
		const sockets = model.groupTextCompletions("frag_output(", 12, []);
		expect(sockets.some((c) => c.kind === "socket" && c.label === "color")).toBe(true);

		const text = "let c = color_ramp(space = ";
		const variants = model.groupTextCompletions(text, text.length, []);
		expect(variants.length).toBeGreaterThan(0);
		expect(variants.every((c) => c.kind === "variant")).toBe(true);
	});

	test("completions at a statement offer node names with their signatures", () => {
		const model = freshModel();
		const text = "let k = time().seconds\n";
		const items = model.groupTextCompletions(text, text.length, []);
		const mul = items.find((c) => c.kind === "node" && c.label === "mul");
		expect(mul?.detail).toContain("(");
	});

	test("an offset inside a surrogate pair completes nothing", () => {
		const model = freshModel();
		expect(model.groupTextCompletions("\u{1F600}", 1, [])).toEqual([]);
	});
});
