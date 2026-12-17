import { type GraphModel, groupTextHighlights } from "$core";
import {
	type Completion,
	type CompletionContext,
	type CompletionResult,
	type CompletionSource,
} from "@codemirror/autocomplete";
import { type Action, type Diagnostic, linter } from "@codemirror/lint";
import { type Extension, RangeSetBuilder, type Text } from "@codemirror/state";
import {
	Decoration,
	type DecorationSet,
	EditorView,
	hoverTooltip,
	keymap,
	ViewPlugin,
	type ViewUpdate,
} from "@codemirror/view";

/** The model's group text calls the pane uses, at a path. */
export type GroupTextPort = Pick<
	GraphModel,
	"groupTextCompletions" | "groupTextDiagnostics" | "groupTextHover" | "groupTextDefinition"
>;

type GroupTextDiagnostic = ReturnType<GraphModel["groupTextDiagnostics"]>[number];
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
 * The core's diagnostics at their UTF-16 ranges in `doc`: errors (red), and notes
 * (blue) with a quick fix that applies the form the note names.
 */
export function groupTextDiagnostics(
	doc: Text,
	found: readonly GroupTextDiagnostic[],
): Diagnostic[] {
	return found
		.map((item) => {
			const diagnostic: Diagnostic = {
				from: item.from,
				to: item.to,
				severity: item.severity === "error" ? "error" : "info",
				message: item.message,
			};
			const fix = item.fix;
			if (fix) {
				const action: Action = {
					name: "Use the editor's form",
					apply(view) {
						view.dispatch({
							changes: { from: fix.from, to: fix.to, insert: fix.text },
						});
					},
				};
				diagnostic.actions = [action];
			}
			return diagnostic;
		})
		.filter((diagnostic) => diagnostic.from <= diagnostic.to && diagnostic.to <= doc.length);
}

/** The pane's linter: the diagnostics of its text at `path`, debounced as the user types. */
export function groupTextLinter(port: GroupTextPort, path: () => readonly string[]): Extension {
	return linter(
		(view) =>
			groupTextDiagnostics(
				view.state.doc,
				port.groupTextDiagnostics(view.state.doc.toString(), path()),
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

/** The CSS class of each kind of semantic token; the colours are in `theme.ts`. */
const TOKEN_CLASS: Record<string, string> = {
	keyword: "cm-wgn-keyword",
	type: "cm-wgn-type",
	typeParameter: "cm-wgn-type",
	class: "cm-wgn-type",
	number: "cm-wgn-number",
	string: "cm-wgn-string",
	comment: "cm-wgn-comment",
	decorator: "cm-wgn-decorator",
	enumMember: "cm-wgn-enum",
	function: "cm-wgn-function",
	property: "cm-wgn-property",
};

const TOKEN_MARKS = new Map<string, Decoration>(
	Object.entries(TOKEN_CLASS).map(([kind, name]) => [kind, Decoration.mark({ class: name })]),
);

/**
 * The marks for the semantic tokens of `text`. Kinds without a colour (operators,
 * variables, parameters) get no mark, so they read as plain text.
 */
export function groupTextMarks(text: string): DecorationSet {
	const builder = new RangeSetBuilder<Decoration>();
	for (const [from, to, kind] of groupTextHighlights(text)) {
		const mark = TOKEN_MARKS.get(kind);
		if (mark && from < to) builder.add(from, to, mark);
	}
	return builder.finish();
}

/** Highlights the text from the core's semantic tokens, rebuilt on each edit. */
export const groupTextHighlighting: Extension = ViewPlugin.fromClass(
	class {
		decorations: DecorationSet;

		constructor(view: EditorView) {
			this.decorations = groupTextMarks(view.state.doc.toString());
		}

		update(update: ViewUpdate) {
			if (update.docChanged) this.decorations = groupTextMarks(update.state.doc.toString());
		}
	},
	{ decorations: (plugin) => plugin.decorations },
);

/** The hover of a name: its declaration or a node's or group's signature. */
export function groupTextHover(port: GroupTextPort, path: () => readonly string[]): Extension {
	return hoverTooltip((view, pos) => {
		const found = port.groupTextHover(view.state.doc.toString(), pos, path());
		if (!found) return null;
		return {
			pos: found.from,
			end: found.to,
			above: true,
			create() {
				const dom = document.createElement("pre");
				dom.className = "cm-wgn-hover";
				dom.textContent = found.text;
				return { dom };
			},
		};
	});
}

/** Moves the selection to the binding the name at the cursor resolves to. */
export function goToDefinition(
	port: GroupTextPort,
	path: () => readonly string[],
	view: EditorView,
	pos: number,
): boolean {
	const found = port.groupTextDefinition(view.state.doc.toString(), pos, path());
	if (!found) return false;
	view.dispatch({
		selection: { anchor: found.from, head: found.to },
		scrollIntoView: true,
		userEvent: "select",
	});
	return true;
}

/** F12 and Mod-click go to the definition of the name under the cursor. */
export function groupTextDefinitions(
	port: GroupTextPort,
	path: () => readonly string[],
): Extension {
	return [
		keymap.of([
			{
				key: "F12",
				run: (view) => goToDefinition(port, path, view, view.state.selection.main.head),
			},
		]),
		EditorView.domEventHandlers({
			mousedown(event, view) {
				if (!(event.ctrlKey || event.metaKey) || event.button !== 0) return false;
				const pos = view.posAtCoords({ x: event.clientX, y: event.clientY });
				if (pos === null || !goToDefinition(port, path, view, pos)) return false;
				event.preventDefault();
				return true;
			},
		}),
	];
}
