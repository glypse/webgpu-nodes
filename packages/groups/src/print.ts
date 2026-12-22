import { GraphModel, type GroupEntry } from "$core";

/**
 * A group printed as group text. `reference` is the group's ref (`id@version`,
 * as a standard library listing or a built entry gives it). `groups` are the
 * entries the group may depend on, as a `.wggroups` file holds them.
 */
export function printGroup(reference: string, groups: readonly GroupEntry[] = []): string {
	const model = new GraphModel();
	if (groups.length > 0) {
		const imported = model.apply({
			kind: "importGroups",
			args: { files: [{ groups: [...groups], assets: [] }] },
		}) as { ok: boolean; error?: unknown };
		if (!imported.ok) {
			throw new Error(`The groups don't import: ${JSON.stringify(imported.error)}`);
		}
	}
	return model.groupAsText(reference);
}
