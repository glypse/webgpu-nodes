import { type GroupEntry, type GroupsFile, packBundle } from "$core";

/** The JSON of a `.wggroups` file holding `groups`, with no assets. */
export function groupsFile(groups: readonly GroupEntry[]): GroupsFile {
	return { groups: [...groups], assets: [] };
}

/** The `.wggroups` bundle (a zip) holding `groups`, as the editor and the MCP server read it. */
export function groupsBundle(groups: readonly GroupEntry[]): Uint8Array {
	return packBundle({
		kind: "groups",
		json: JSON.stringify(groupsFile(groups)),
		files: [],
	});
}
