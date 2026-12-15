import { buildGroupText, type GroupEntry, type GroupTextBuild } from "$core";

/**
 * Builds a group text file into its groups, with the notes on the spellings it
 * accepts. `earlier` are the entries of the files built before it, which it may
 * call by their names. On any error nothing is built and the errors are returned.
 */
export function buildGroups(text: string, earlier: readonly GroupEntry[] = []): GroupTextBuild {
	return buildGroupText(text, earlier);
}
