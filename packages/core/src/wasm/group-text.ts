// Group text built without a model: a text file's groups, or its errors.

import type { GroupEntry } from "../generated/GroupEntry";
import { core } from "./init";
import type { GroupTextDiagnostic } from "./model";

export type GroupTextBuild =
	| {
			readonly ok: true;
			readonly entries: readonly GroupEntry[];
			readonly notes: readonly GroupTextDiagnostic[];
	  }
	| {
			readonly ok: false;
			readonly errors: readonly GroupTextDiagnostic[];
			readonly notes: readonly GroupTextDiagnostic[];
	  };

/**
 * Builds a group text file. `earlier` are the entries of the files built before
 * it: its groups may call them. Nothing is built when the text has an error.
 */
export function buildGroupText(text: string, earlier: readonly GroupEntry[] = []): GroupTextBuild {
	return JSON.parse(core().buildGroupText(text, JSON.stringify(earlier))) as GroupTextBuild;
}

/** A highlighting token: its UTF-16 range, its kind (`keyword`, `variable`, ...) and whether it declares its name. */
export type GroupTextHighlight = readonly [
	from: number,
	to: number,
	kind: string,
	declaration: boolean,
];

/** The semantic tokens of `text`, sorted by position, without checking or lowering it. */
export function groupTextHighlights(text: string): GroupTextHighlight[] {
	return JSON.parse(core().groupTextHighlights(text)) as GroupTextHighlight[];
}
