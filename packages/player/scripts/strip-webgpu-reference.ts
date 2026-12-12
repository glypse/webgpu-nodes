/**
 * Removes the `@webgpu/types` reference that `src/` keeps for the repo's own compile, from the built
 * JavaScript and declarations. A published file must not name a package consumers don't install, and
 * TypeScript's `lib.dom` already declares the WebGPU API.
 */
import { join } from "node:path";

const dist = join(import.meta.dir, "../dist");
const reference = /^\/\/\/ <reference types="@webgpu\/types" \/>\r?\n/gm;

for await (const path of new Bun.Glob("**/*.{js,d.ts}").scan({ cwd: dist, absolute: true })) {
	const text = await Bun.file(path).text();
	const stripped = text.replace(reference, "");
	if (stripped !== text) await Bun.write(path, stripped);
}
