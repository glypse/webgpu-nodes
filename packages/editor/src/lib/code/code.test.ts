import { describe, expect, test } from "bun:test";

import { CompletionContext } from "@codemirror/autocomplete";
import { EditorState } from "@codemirror/state";
import type { DecorationSet } from "@codemirror/view";

import { GraphManager } from "../graph-manager.svelte";
import {
	groupTextCompletionSource,
	groupTextDiagnostics,
	groupTextMarks,
	type GroupTextPort,
} from "./group-text";

const TEXT = "let k = time().seconds\nfrag_output(colr = k)\nlet j = bogus_node()";

/** The text of each mark in `marks`, with its class. */
function markedTokens(text: string, marks: DecorationSet): [string, string][] {
	const found: [string, string][] = [];
	marks.between(0, text.length, (from, to, value) => {
		const spec: unknown = value.spec;
		const kind =
			typeof spec === "object" && spec !== null && "class" in spec ? String(spec.class) : "";
		found.push([text.slice(from, to), kind]);
	});
	return found;
}

describe("diagnostics", () => {
	test("each diagnostic sits on the core's range, in the editor's offsets", () => {
		const graph = new GraphManager();
		const doc = EditorState.create({ doc: TEXT }).doc;
		const found = groupTextDiagnostics(doc, graph.groupTextDiagnostics(TEXT, []));

		expect(
			found.map((d) => [
				doc.lineAt(d.from).number,
				doc.sliceString(d.from, d.to),
				d.severity,
			]),
		).toEqual([
			[2, "colr", "error"],
			[3, "bogus_node", "error"],
		]);
	});

	test("a clean text has no diagnostics", () => {
		const graph = new GraphManager();
		const text = "let k = time().seconds\nfrag_output(color = k)";
		const doc = EditorState.create({ doc: text }).doc;
		expect(groupTextDiagnostics(doc, graph.groupTextDiagnostics(text, []))).toEqual([]);
	});

	test("a note's quick fix is an action on its diagnostic", () => {
		const graph = new GraphManager();
		const text = "let c = vec4f(0.5)\nlet r = c.rgb\nfrag_output(color = r)";
		const doc = EditorState.create({ doc: text }).doc;
		const found = groupTextDiagnostics(doc, graph.groupTextDiagnostics(text, []));
		const note = found.find((d) => d.severity === "info");
		expect(note?.actions?.length).toBe(1);
		expect(doc.sliceString(note?.from ?? 0, note?.to ?? 0)).toBe("rgb");
	});
});

describe("highlighting", () => {
	test("the core's semantic tokens become marks with their classes", () => {
		const text = 'let _qa = vec3f(1.5, 2) // tail\n@category("""multi\nline""")';
		expect(markedTokens(text, groupTextMarks(text))).toEqual([
			["let", "cm-wgn-keyword"],
			["vec3f", "cm-wgn-function"],
			["1.5", "cm-wgn-number"],
			["2", "cm-wgn-number"],
			["// tail", "cm-wgn-comment"],
			["category", "cm-wgn-decorator"],
			['"""multi\nline"""', "cm-wgn-string"],
		]);
	});
});

describe("hover and definition", () => {
	test("the hover of a name is its declaration", () => {
		const graph = new GraphManager();
		const text = "let k = time().seconds\nfrag_output(color = k)";
		const offset = text.lastIndexOf("k");
		expect(graph.groupTextHover(text, offset, [])).toMatchObject({
			from: offset,
			to: offset + 1,
			text: "let k",
		});
	});

	test("the definition of a name is its binding within the text", () => {
		const graph = new GraphManager();
		const text = "let k = time().seconds\nfrag_output(color = k)";
		expect(graph.groupTextDefinition(text, text.lastIndexOf("k"), [])).toEqual({
			from: 4,
			to: 5,
		});
		expect(graph.groupTextDefinition(text, 0, [])).toBeNull();
	});
});

describe("completions", () => {
	test("the model's completions reach the editor at the word before the cursor", () => {
		const calls: { text: string; offset: number; path: readonly string[] }[] = [];
		const port: GroupTextPort = {
			groupTextDiagnostics: () => [],
			groupTextHover: () => null,
			groupTextDefinition: () => null,
			groupTextCompletions: (text, offset, path) => {
				calls.push({ text, offset, path });
				return [{ label: "color", kind: "socket", detail: "vec4f" }];
			},
		};
		const state = EditorState.create({ doc: "frag_output(co" });
		const source = groupTextCompletionSource(port, () => ["g"]);
		const result = source(new CompletionContext(state, state.doc.length, false));

		expect(calls).toEqual([{ text: "frag_output(co", offset: 14, path: ["g"] }]);
		expect(result).toMatchObject({
			from: 12,
			options: [{ label: "color", type: "property", detail: "vec4f" }],
		});
	});

	test("the model offers the sockets of a call", async () => {
		const graph = new GraphManager();
		const state = EditorState.create({ doc: "frag_output(" });
		const source = groupTextCompletionSource(graph, () => []);
		const result = await source(new CompletionContext(state, state.doc.length, true));
		const options = result && "options" in result ? result.options : [];
		expect(options.some((o) => o.label === "color" && o.type === "property")).toBe(true);
	});
});
