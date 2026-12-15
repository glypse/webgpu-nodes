import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import type { GroupEntry, GroupTextDiagnostic } from "$core";

import { buildGroups } from "../build";

/** A group text problem, with the file it is in. */
export type SourceDiagnostic = GroupTextDiagnostic & { readonly file: string };

/** Whether a path is a group text file, the only source the CLI builds. */
export function isSource(path: string): boolean {
	return path.endsWith(".wgn");
}

/**
 * Builds the group text files in command order, so a file's groups may call the
 * groups of the files before it. Every file is built, so every error is reported.
 * A group a file defines twice (in two files) is an error.
 */
export async function loadSources(files: readonly string[]): Promise<{
	readonly entries: readonly GroupEntry[];
	readonly notes: readonly SourceDiagnostic[];
	readonly errors: readonly SourceDiagnostic[];
}> {
	const entries: GroupEntry[] = [];
	const notes: SourceDiagnostic[] = [];
	const errors: SourceDiagnostic[] = [];
	const definedIn = new Map<string, string>();
	for (const input of files) {
		const file = resolve(input);
		let text: string;
		try {
			text = await readFile(file, "utf8");
		} catch (error) {
			errors.push({
				file,
				line: 0,
				column: 0,
				code: "read",
				message: error instanceof Error ? error.message : String(error),
			});
			continue;
		}
		const built = buildGroups(text, entries);
		if (!built.ok) {
			errors.push(...built.errors.map((error) => ({ ...error, file })));
			continue;
		}
		notes.push(...built.notes.map((note) => ({ ...note, file })));
		for (const entry of built.entries) {
			const bare = entry.id.split("@")[0] ?? entry.id;
			const earlier = definedIn.get(bare);
			if (earlier !== undefined) {
				errors.push({
					file,
					line: 0,
					column: 0,
					code: "duplicate",
					message: `group "${bare}" is also defined in ${earlier}`,
				});
				continue;
			}
			definedIn.set(bare, file);
			entries.push(entry);
		}
	}
	return { entries, notes, errors };
}

/** `file:line:column`, or just the file when the position isn't known. */
export function locationOf(diagnostic: SourceDiagnostic): string {
	return diagnostic.line > 0
		? `${diagnostic.file}:${String(diagnostic.line)}:${String(diagnostic.column)}`
		: diagnostic.file;
}
