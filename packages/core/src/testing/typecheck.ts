import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";

/** A generated file, its path relative to the check's folder. */
export type SourceFile = { readonly path: string; readonly contents: string };

/** A diagnostic `tsc` gave, its file relative to the check's folder. */
export type Diagnostic = { readonly file: string; readonly message: string };

const CORE = join(import.meta.dir, "../..");
const ROOT = join(CORE, "../..");
const PLAYER = join(ROOT, "packages/player/src");

/**
 * Type-checks `files` with `tsc --noEmit` under the repo's strict options,
 * with `$core`, `$player` and `$player/element` resolved to their sources.
 * `.js` files are checked too, with their JSDoc types. Returns every
 * diagnostic, so a caller can pick out the files it wrote.
 */
export async function typecheck(files: readonly SourceFile[]): Promise<Diagnostic[]> {
	// tsc reports real paths, and the temporary folder can be a symlink (macOS: /var).
	const dir = await realpath(await mkdtemp(join(tmpdir(), "typecheck-")));
	try {
		for (const file of files) {
			const target = join(dir, file.path);
			await mkdir(dirname(target), { recursive: true });
			await writeFile(target, file.contents);
		}
		const hasJs = files.some((file) => file.path.endsWith(".js"));
		const config = {
			extends: join(ROOT, "tsconfig.base.json"),
			compilerOptions: {
				noEmit: true,
				// The frame module binds every intermediate value, including those no output reads.
				noUnusedLocals: false,
				declaration: false,
				declarationMap: false,
				emitDeclarationOnly: false,
				noEmitOnError: false,
				customConditions: [],
				types: [],
				lib: ["esnext", "DOM", "DOM.Iterable"],
				allowJs: hasJs,
				checkJs: hasJs,
				// Generated JavaScript leaves the frame module's inputs untyped: an implicit `any` there is accepted.
				noImplicitAny: hasJs ? false : undefined,
				// Their casts are types only, so JavaScript's index accesses read as possibly undefined.
				noUncheckedIndexedAccess: hasJs ? false : undefined,
				paths: {
					$core: [join(CORE, "src/index.ts")],
					$player: [join(PLAYER, "index.ts")],
					"$player/element": [join(PLAYER, "element.ts")],
					"$player/element/*": [join(PLAYER, "element-*.ts")],
					"$player/wasm/*": [join(PLAYER, "wasm/*.ts")],
				},
			},
			files: files.map((file) => join(dir, file.path)),
		};
		const configPath = join(dir, "tsconfig.json");
		await writeFile(configPath, JSON.stringify(config, null, "\t"));
		const tsc = join(ROOT, "node_modules/typescript/bin/tsc");
		const run = Bun.spawn(
			[process.execPath, tsc, "--noEmit", "--pretty", "false", "-p", configPath],
			{
				stdout: "pipe",
				stderr: "pipe",
			},
		);
		const [output] = await Promise.all([
			new Response(run.stdout).text(),
			new Response(run.stderr).text(),
		]);
		await run.exited;
		return parseDiagnostics(output, dir);
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
}

/**
 * The diagnostics in `tsc --pretty false` output, with their files relative to `dir`. Lines may
 * end in `\r\n`, as they do on Windows.
 */
export function parseDiagnostics(output: string, dir: string): Diagnostic[] {
	const diagnostics: { file: string; message: string }[] = [];
	for (const line of output.split(/\r?\n/)) {
		const found = /^(.+?)\((\d+),(\d+)\): (error|warning) (TS\d+): (.*)$/.exec(line);
		if (found) {
			const [, file = "", row = "", column = "", , code = "", message = ""] = found;
			diagnostics.push({
				file: relative(dir, resolve(process.cwd(), file)),
				message: `${row}:${column} ${code} ${message}`,
			});
		} else if (/^\s/.test(line) && diagnostics.length > 0) {
			// The details under a diagnostic: its message continues on indented lines.
			const last = diagnostics[diagnostics.length - 1];
			if (last) last.message += `\n${line}`;
		}
	}
	return diagnostics;
}
