import { expect, test } from "bun:test";
import { join, relative } from "node:path";

import { executable, posixPath } from "$core/host";

/**
 * Every standard library group and group-text fixture (the `err` fixtures are
 * broken on purpose, so they're left out) parses with no ERROR or MISSING node. The
 * parse runs in `grammar/`, where tree-sitter finds the grammar.
 */
const zed = join(import.meta.dir, "..");
const repo = join(zed, "..", "..");
const treeSitter = join(zed, "node_modules", ".bin", executable("tree-sitter"));
const roots = [
	join(repo, "packages", "core", "crates", "stdlib", "groups"),
	join(repo, "packages", "core", "crates", "group-text", "tests"),
];

async function corpus(): Promise<string[]> {
	const found: string[] = [];
	const glob = new Bun.Glob("**/*.wgn");
	for (const root of roots) {
		for await (const path of glob.scan({ cwd: root, absolute: true })) {
			const inRoot = posixPath(relative(root, path));
			if (inRoot.split("/").some((part) => part.startsWith("err"))) continue;
			found.push(path);
		}
	}
	return found.sort();
}

test("every standard library group and fixture parses with no error node", async () => {
	const files = await corpus();
	expect(files.length).toBeGreaterThan(100);

	const run = Bun.spawn([treeSitter, "parse", ...files], {
		cwd: join(zed, "grammar"),
		stdout: "pipe",
		stderr: "pipe",
	});
	const [stdout] = await Promise.all([new Response(run.stdout).text(), run.exited]);
	const errors = stdout.split("\n").filter((line) => /ERROR|MISSING/.test(line));
	expect(errors).toEqual([]);
});
