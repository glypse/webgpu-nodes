import { EditorView } from "@codemirror/view";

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

/** The colour of each semantic token kind the highlighter marks (see `group-text.ts`). */
export const codeHighlight = EditorView.theme({
	".cm-wgn-keyword": { color: "var(--color-zone-passes)" },
	".cm-wgn-string": { color: "var(--color-zone-simulation)" },
	".cm-wgn-number": { color: "var(--color-texture)" },
	".cm-wgn-type": { color: "var(--primary)" },
	".cm-wgn-comment": { color: "var(--muted-foreground)", fontStyle: "italic" },
	".cm-wgn-decorator": { color: "var(--color-zone-repeat)" },
	".cm-wgn-enum": { color: "var(--muted-foreground)" },
	".cm-wgn-function, .cm-wgn-property": { color: "var(--foreground)" },
	".cm-wgn-hover": {
		margin: "0",
		padding: "4px 8px",
		fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
		fontSize: "12px",
		whiteSpace: "pre-wrap",
	},
});
