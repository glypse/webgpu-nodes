/**
 * Builds the group text grammar. `grammar/grammar.ts` is compiled to `grammar.js`,
 * and `tree-sitter generate` writes the parser into `grammar/src`. With `--check`,
 * the generation runs in a scratch directory and the command fails when the committed
 * `src` differs from it, so a change to `grammar.ts` can't ship without its parser.
 */
import { copyFile, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";

import { executable } from "$core/host";

const root = join(import.meta.dir, "..");
const grammarDir = join(root, "grammar");
const treeSitter = join(root, "node_modules", ".bin", executable("tree-sitter"));
const header = "// Generated from grammar.ts by scripts/build-grammar.ts. Do not edit.\n";

/** Compiles `dir/grammar.ts` to `dir/grammar.js` and generates the parser in `dir/src`. */
async function generate(dir: string): Promise<void> {
	const source = await readFile(join(dir, "grammar.ts"), "utf8");
	const compiled = new Bun.Transpiler({ loader: "ts", target: "node" }).transformSync(source);
	await writeFile(join(dir, "grammar.js"), header + compiled);

	const run = Bun.spawn([treeSitter, "generate"], { cwd: dir, stdout: "pipe", stderr: "pipe" });
	const [stdout, stderr, code] = await Promise.all([
		new Response(run.stdout).text(),
		new Response(run.stderr).text(),
		run.exited,
	]);
	if (code !== 0) {
		throw new Error(`tree-sitter generate failed (${String(code)}):\n${stdout}${stderr}`);
	}
}

/** Every file under `dir`, relative to it, sorted. */
async function filesUnder(dir: string, prefix = ""): Promise<string[]> {
	const found: string[] = [];
	for (const entry of await readdir(join(dir, prefix), { withFileTypes: true })) {
		const path = join(prefix, entry.name);
		if (entry.isDirectory()) found.push(...(await filesUnder(dir, path)));
		else found.push(path);
	}
	return found.sort();
}

async function check(): Promise<void> {
	const scratch = await mkdtemp(join(tmpdir(), "group-text-grammar-"));
	try {
		await copyFile(join(grammarDir, "grammar.ts"), join(scratch, "grammar.ts"));
		await copyFile(join(grammarDir, "tree-sitter.json"), join(scratch, "tree-sitter.json"));
		await generate(scratch);

		const committed = await filesUnder(grammarDir, "src");
		const fresh = await filesUnder(scratch, "src");
		const stale: string[] = [];
		if (committed.join("\n") !== fresh.join("\n")) {
			stale.push("the set of files in grammar/src");
		}
		for (const file of fresh) {
			const generated = await readFile(join(scratch, file), "utf8");
			const current = await readFile(join(grammarDir, file), "utf8").catch(() => undefined);
			if (current !== generated) stale.push(relative(root, join(grammarDir, file)));
		}
		if (stale.length > 0) {
			throw new Error(
				`grammar/src is out of date with grammar.ts; run \`bun nx run zed:build\`:\n${stale.join("\n")}`,
			);
		}
	} finally {
		await rm(scratch, { recursive: true, force: true });
	}
}

if (process.argv.includes("--check")) {
	await check();
	console.log("grammar/src is up to date with grammar.ts");
} else {
	await generate(grammarDir);
	console.log("grammar/grammar.js and grammar/src written");
}
