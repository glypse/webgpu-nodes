import { expect, test } from "bun:test";

import { initCore } from "./init";
import { GraphModel, libraryGroupDocument, ROOT_ID } from "./model";
import { standardLibrary } from "./static";

await initCore();

test("a library group the project doesn't use reads as the library's own", () => {
	const model = new GraphModel({ definitions: { [ROOT_ID]: { nodes: [], edges: [] } } });
	const entry = standardLibrary.find((e) => e.id === "std-pixel-sort");
	if (!entry) throw new Error("the library has no Pixel Sort");
	expect(model.definition(entry.ref)).toEqual(libraryGroupDocument(entry.id));
	expect(model.definition("std-nothing@0")).toBeUndefined();

	const instance = model.apply({
		kind: "addMenuEntry",
		args: { entry: { key: `group:${entry.id}` }, position: { x: 0, y: 0 } },
	}) as string;
	model.undo();
	expect(model.resolveNode(instance)).toBeUndefined();
	expect(model.definition(entry.ref)).toEqual(libraryGroupDocument(entry.id));
	model.redo();
	expect(model.definitionRefOf(instance)).toBe(entry.ref);
	expect(model.definition(entry.ref)).toEqual(libraryGroupDocument(entry.id));
});
