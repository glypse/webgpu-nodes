/**
 * Builds `src/lib/mode-init.ts` into `static/mode-init.js`, the classic script the editor's
 * page loads in its head, before its loading shell is painted.
 */
import { join } from "node:path";

const WEB = join(import.meta.dir, "..");
const result = await Bun.build({
	entrypoints: [join(WEB, "src/lib/mode-init.ts")],
	format: "iife",
	minify: true,
	target: "browser",
});
if (!result.success) {
	for (const log of result.logs) console.error(log);
	throw new Error("mode-init.ts did not build");
}
const [output] = result.outputs;
if (!output) throw new Error("mode-init.ts built no output");
await Bun.write(join(WEB, "static/mode-init.js"), await output.text());
console.log("Built static/mode-init.js");
