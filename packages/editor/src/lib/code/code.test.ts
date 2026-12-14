import { describe, expect, test } from "bun:test";

import { CompletionContext } from "@codemirror/autocomplete";
import { EditorState } from "@codemirror/state";
import { classHighlighter, highlightTree } from "@lezer/highlight";

import { GraphManager } from "../graph-manager.svelte";
import {
	groupTextCompletionSource,
	groupTextDiagnostics,
	groupTextLanguage,
	type GroupTextPort,
} from "./group-text";

const TEXT = "let k = time().seconds\nfrag_output(colr = k)\nlet j = bogus_node()";

describe("diagnostics", () => {
	test("each error sits on its token, at the checker's line and column", () => {
		const graph = new GraphManager();
		const doc = EditorState.create({ doc: TEXT }).doc;
		const found = groupTextDiagnostics(doc, graph.groupTextCheck(TEXT, []));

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
		expect(groupTextDiagnostics(doc, graph.groupTextCheck(text, []))).toEqual([]);
	});
});

describe("highlighting", () => {
	test("keywords, types, handles, attributes, numbers, strings and comments get their tokens", () => {
		const text = 'let _qa = vec3f(1.5, 2) // tail\n@category("""multi\nline""")';
		const tokens: [string, string][] = [];
		highlightTree(groupTextLanguage.parser.parse(text), classHighlighter, (from, to, cls) => {
			tokens.push([text.slice(from, to), cls]);
		});

		expect(tokens).toEqual([
			["let", "tok-keyword"],
			["_qa", "tok-labelName"],
			["vec3f", "tok-typeName"],
			["1.5", "tok-number"],
			["2", "tok-number"],
			["// tail", "tok-comment"],
			["@category", "tok-meta"],
			['"""multi', "tok-string"],
			['line"""', "tok-string"],
		]);
	});
});

describe("completions", () => {
	test("the model's completions reach the editor at the word before the cursor", () => {
		const calls: { text: string; offset: number; path: readonly string[] }[] = [];
		const port: GroupTextPort = {
			groupTextCheck: () => ({ errors: [], notes: [] }),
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
