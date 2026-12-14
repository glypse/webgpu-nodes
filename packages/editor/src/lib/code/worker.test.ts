import { describe, expect, test } from "bun:test";

import { GraphManager } from "../graph-manager.svelte";

const VALID = "let k = time().seconds\nfrag_output(color = k)";

describe("applying the pane's text", () => {
	test("a valid text changes the model as one undo step and reprints from it", () => {
		const graph = new GraphManager();
		const undo = graph.historyCounts.undo;
		const answer = graph.groupTextApply(VALID, graph.path);

		expect(answer.ok).toBe(true);
		expect(graph.historyCounts.undo).toBe(undo + 1);
		expect(graph.documentAsText(graph.activeDefinitionRef)).toContain("k = time");
	});

	test("a text with an error is refused and changes nothing", () => {
		const graph = new GraphManager();
		const nodes = graph.root.nodes.length;
		const undo = graph.historyCounts.undo;
		const answer = graph.groupTextApply("let k = time().seconds\nbogus_node()", graph.path);

		expect(answer.ok).toBe(false);
		if (answer.ok) return;
		expect(answer.errors.map((e) => e.code)).toEqual(["unknown-node"]);
		expect(graph.root.nodes.length).toBe(nodes);
		expect(graph.historyCounts.undo).toBe(undo);
	});

	test("the document's text is memoised until the model changes", () => {
		const graph = new GraphManager();
		const before = graph.documentAsText(graph.activeDefinitionRef);
		expect(graph.documentAsText(graph.activeDefinitionRef)).toBe(before);
		graph.groupTextApply(VALID, graph.path);
		expect(graph.documentAsText(graph.activeDefinitionRef)).not.toBe(before);
	});
});
