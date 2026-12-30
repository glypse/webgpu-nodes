// Writes the export of the root-interface fixture into the export test route,
// before the app builds: the export's files as the app serves them. The
// generated folder is not committed.
import { join } from "node:path";

import { GraphModel, type GraphProject } from "$core";

const ROOT = join(import.meta.dir, "../../..");
const FIXTURE = join(ROOT, "fixtures/props/root-interface");
const OUT = join(import.meta.dir, "../src/routes/export-test/generated");

const project = JSON.parse(await Bun.file(join(FIXTURE, "project.json")).text()) as GraphProject;
if (project.assets?.length) {
	throw new Error("the export test route can't copy assets yet");
}
const model = new GraphModel(project);
const exported = await model.exportProject({
	tag: "export-fixture",
	renderers: ["webgpu", "webgl2"],
	language: "typescript",
	mode: "npm",
	framework: null,
});
if (exported.tracking !== null) {
	throw new Error("The fixture export tracks something, and its points need the editor.");
}
model.dispose();

await Bun.$`rm -rf ${OUT} && mkdir -p ${OUT}`;
for (const file of exported.files) {
	await Bun.write(join(OUT, file.path), file.contents);
}
