import { expect, it } from "bun:test";

// An export loads this package without the core's WASM, so only types may come from `$core`:
// `import type`, which verbatimModuleSyntax erases whole. An inline `type` specifier still keeps
// the module's side effects.
it("imports nothing from $core but with `import type`", async () => {
	const statement = /\b(?:import|export)\s+(?!type\s)[^;]*?from\s*["']\$core(?:\/[^"']*)?["']/;
	const dynamic = /\bimport\(\s*["']\$core/;
	const offenders: string[] = [];
	for await (const path of new Bun.Glob("**/*.ts").scan({
		cwd: import.meta.dir,
		absolute: true,
	})) {
		if (path === import.meta.path) continue;
		const text = await Bun.file(path).text();
		if (statement.test(text) || dynamic.test(text)) offenders.push(path);
	}
	expect(offenders).toEqual([]);
});
