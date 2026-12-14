import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { EditorView } from "@codemirror/view";
import { tags } from "@lezer/highlight";

/**
 * The code pane's look, in the theme's tokens: the editor's surfaces and text come
 * from the same variables as the rest of the app, so light and dark follow the
 * `.dark` class without a second set of rules.
 */
export const codeTheme = EditorView.theme({
	"&": {
		height: "100%",
		color: "var(--foreground)",
		backgroundColor: "var(--background)",
		fontSize: "13px",
	},
	".cm-scroller": { fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace" },
	".cm-content": { caretColor: "var(--foreground)" },
	".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--foreground)" },
	".cm-gutters": {
		backgroundColor: "var(--background)",
		color: "var(--muted-foreground)",
		border: "none",
	},
	".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "var(--muted)" },
	"&.cm-focused .cm-selectionBackground, .cm-selectionBackground": {
		backgroundColor: "var(--accent)",
	},
	".cm-tooltip": {
		backgroundColor: "var(--popover)",
		color: "var(--popover-foreground)",
		border: "1px solid var(--border)",
		borderRadius: "var(--radius)",
	},
	".cm-tooltip-autocomplete ul li[aria-selected]": {
		backgroundColor: "var(--accent)",
		color: "var(--accent-foreground)",
	},
	".cm-diagnostic-error": { borderLeftColor: "var(--destructive)" },
	".cm-lintRange-error": {
		backgroundImage: "none",
		textDecoration: "underline wavy var(--destructive)",
	},
	".cm-lintRange-warning": {
		backgroundImage: "none",
		textDecoration: "underline wavy var(--color-zone-simulation)",
	},
});

const highlight = HighlightStyle.define([
	{ tag: [tags.keyword, tags.modifier, tags.operatorKeyword], color: "var(--color-zone-passes)" },
	{ tag: [tags.string, tags.special(tags.string)], color: "var(--color-zone-simulation)" },
	{ tag: [tags.number, tags.bool, tags.null], color: "var(--color-texture)" },
	{ tag: [tags.typeName, tags.className], color: "var(--primary)" },
	{ tag: [tags.comment], color: "var(--muted-foreground)", fontStyle: "italic" },
	{ tag: [tags.propertyName, tags.function(tags.variableName)], color: "var(--foreground)" },
	{ tag: tags.meta, color: "var(--color-zone-repeat)" },
	{ tag: tags.labelName, color: "var(--muted-foreground)" },
]);

export const codeHighlight = syntaxHighlighting(highlight);
