import { type GroupDefinition, groupsFile, packBundle } from "$core";

/** The `.groups` bundle (a zip) holding `groups`, as the editor and the MCP server read it. */
export function groupsBundle(groups: readonly GroupDefinition[]): Uint8Array {
	return packBundle({
		kind: "groups",
		json: JSON.stringify(groupsFile(groups)),
		files: [],
	});
}
