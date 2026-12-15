import type { GraphModel } from "$core";
import {
	type Completion,
	type CompletionContext,
	type CompletionResult,
	type CompletionSource,
} from "@codemirror/autocomplete";
import { StreamLanguage, type StreamParser } from "@codemirror/language";
import { type Diagnostic, linter } from "@codemirror/lint";
import type { Extension, Text } from "@codemirror/state";

/** The model's group text calls the pane uses: checking and completing a text at a path. */
export type GroupTextPort = Pick<GraphModel, "groupTextCheck" | "groupTextCompletions">;

type GroupTextCheck = ReturnType<GraphModel["groupTextCheck"]>;
type GroupTextDiagnostic = GroupTextCheck["errors"][number];
type GroupTextCompletion = ReturnType<GraphModel["groupTextCompletions"]>[number];

/** How long the pane waits after an edit before it checks the text. */
export const CHECK_DELAY_MS = 300;

/** CodeMirror's icon for each kind of completion. */
const COMPLETION_TYPES: Record<GroupTextCompletion["kind"], string> = {
	node: "function",
	group: "class",
	socket: "property",
	variant: "enum",
	name: "variable",
};

/**
 * The checker's errors (red) and notes (blue) at their positions in `doc`. The
 * checker counts lines and columns from one; a diagnostic covers the token it starts on.
 */
export function groupTextDiagnostics(doc: Text, check: GroupTextCheck): Diagnostic[] {
	return [
		...check.errors.map((error) => toDiagnostic(doc, error, "error")),
		...check.notes.map((note) => toDiagnostic(doc, note, "info")),
	];
}

function toDiagnostic(
	doc: Text,
	item: GroupTextDiagnostic,
	severity: "error" | "info",
): Diagnostic {
	const line = doc.line(Math.min(Math.max(item.line, 1), doc.lines));
	const from = line.from + Math.min(Math.max(item.column - 1, 0), line.length);
	const token = /^[\w@]+|^\S/.exec(doc.sliceString(from, line.to));
	return {
		from,
		to: token ? from + token[0].length : from,
		severity,
		message: item.message,
	};
}

/** The pane's linter: the check of its text at `path`, debounced as the user types. */
export function groupTextLinter(port: GroupTextPort, path: () => readonly string[]): Extension {
	return linter(
		(view) =>
			groupTextDiagnostics(
				view.state.doc,
				port.groupTextCheck(view.state.doc.toString(), path()),
			),
		{ delay: CHECK_DELAY_MS },
	);
}

/** The pane's completions: the model's, at the word before the cursor. */
export function groupTextCompletionSource(
	port: GroupTextPort,
	path: () => readonly string[],
): CompletionSource {
	return (context: CompletionContext): CompletionResult | null => {
		const word = context.matchBefore(/[\w@]*/);
		if (!word || (word.from === word.to && !context.explicit)) return null;
		const items = port.groupTextCompletions(context.state.doc.toString(), context.pos, path());
		return {
			from: word.from,
			validFor: /^[\w@]*$/,
			options: items.map((item): Completion => ({
				label: item.label,
				type: COMPLETION_TYPES[item.kind],
				detail: item.detail,
			})),
		};
	};
}

const KEYWORDS = new Set([
	"group",
	"in",
	"out",
	"let",
	"type",
	"enum",
	"frame",
	"repeat",
	"passes",
	"simulate",
	"render",
	"state",
	"match",
	"as",
	"delete",
	"rename",
	"to",
	"wgsl",
]);

const TYPE_NAMES = new Set(["f32", "i32", "u32", "bool", "texture", "array"]);
const VECTOR_TYPE = /^vec[234][fiub]$/;

type TokenState = { inBlock: boolean };

const groupTextParser: StreamParser<TokenState> = {
	name: "group-text",
	startState: () => ({ inBlock: false }),
	copyState: (state) => ({ ...state }),
	token(stream, state) {
		// A `"""` block can run over lines, so its state carries from one line to the next.
		if (state.inBlock || stream.match('"""')) {
			state.inBlock = true;
			while (!stream.eol()) {
				if (stream.match('"""')) {
					state.inBlock = false;
					break;
				}
				stream.next();
			}
			return "string";
		}
		if (stream.eatSpace()) return null;
		if (stream.match("//")) {
			stream.skipToEnd();
			return "comment";
		}
		if (stream.eat('"')) {
			let escaped = false;
			while (!stream.eol()) {
				const ch = stream.next();
				if (escaped) escaped = false;
				else if (ch === "\\") escaped = true;
				else if (ch === '"') break;
			}
			return "string";
		}
		if (stream.match(/@[A-Za-z_]\w*/)) return "meta";
		// A handle is an underscore and two or three letters, as the printer writes them.
		if (stream.match(/_[A-Za-z]{2,3}\b/)) return "labelName";
		if (stream.match(/(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?[fiu]?/)) return "number";
		if (stream.match(/[A-Za-z_]\w*/)) {
			const word = stream.current();
			if (KEYWORDS.has(word)) return "keyword";
			if (TYPE_NAMES.has(word) || VECTOR_TYPE.test(word)) return "typeName";
			return null;
		}
		stream.next();
		return null;
	},
};

export const groupTextLanguage = StreamLanguage.define(groupTextParser);
