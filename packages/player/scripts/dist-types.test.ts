import { describe, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

// The package's types must resolve without `$core`, which is private, and must not reach core's
// WASM glue: exports never load the core's WASM, and its declarations use `Symbol.dispose`, which
// a consumer's default `lib` lacks. These run over the built `dist/`: the `build` target runs
// first (project.json), and the tests skip when it is absent.
const player = join(import.meta.dir, "..");
const dist = join(player, "dist");
const built = existsSync(join(dist, "element.d.ts"));

/** The consumer of `element.d.ts`: it names the public types, so their declarations are checked. */
const consumerSource = (element: string) =>
	[
		`import type { PropsSchema, ShaderElement } from "${element}";`,
		"export const probe: [PropsSchema | undefined, ShaderElement | undefined] = [",
		"\tundefined,",
		"\tundefined,",
		"];",
		"",
	].join("\n");

/** Type-checks the consumer under `compilerOptions`, and returns tsc's exit code and output. */
async function typeCheckConsumer(compilerOptions: Record<string, unknown>) {
	const scratch = await mkdtemp(join(tmpdir(), "player-consumer-"));
	try {
		await writeFile(join(scratch, "consumer.ts"), consumerSource(join(dist, "element.js")));
		await writeFile(
			join(scratch, "tsconfig.json"),
			JSON.stringify({
				compilerOptions: {
					strict: true,
					noEmit: true,
					module: "esnext",
					moduleResolution: "bundler",
					target: "esnext",
					types: [],
					skipLibCheck: false,
					...compilerOptions,
				},
				files: ["consumer.ts"],
			}),
		);
		const tsc = createRequire(import.meta.url).resolve("typescript/bin/tsc");
		const run = Bun.spawn([process.execPath, tsc, "-p", join(scratch, "tsconfig.json")], {
			stdout: "pipe",
			stderr: "pipe",
		});
		const [stdout, stderr, code] = await Promise.all([
			new Response(run.stdout).text(),
			new Response(run.stderr).text(),
			run.exited,
		]);
		return { code, output: stdout + stderr };
	} finally {
		await rm(scratch, { recursive: true, force: true });
	}
}

describe.skipIf(!built)("built dist", () => {
	test("no file in dist mentions $core", async () => {
		const offenders: string[] = [];
		for await (const path of new Bun.Glob("**/*").scan({ cwd: dist, absolute: true })) {
			if ((await Bun.file(path).text()).includes("$core")) offenders.push(path);
		}
		expect(offenders).toEqual([]);
	});

	test("no declaration in dist mentions core's WASM glue or Symbol.dispose", async () => {
		const offenders: string[] = [];
		for await (const path of new Bun.Glob("**/*.d.ts").scan({ cwd: dist, absolute: true })) {
			const text = await Bun.file(path).text();
			if (text.includes("core_wasm") || text.includes("Symbol.dispose")) offenders.push(path);
		}
		expect(offenders).toEqual([]);
	});

	test("dist copies no external declarations", () => {
		expect(existsSync(join(dist, "core-types", "external"))).toBe(false);
	});

	test("a consumer of element.d.ts type-checks with no paths mapping", async () => {
		expect(await typeCheckConsumer({ lib: ["esnext", "DOM", "DOM.Iterable"] })).toEqual({
			code: 0,
			output: "",
		});
	}, 120_000);

	test("a consumer under lib es2022 and DOM, skipLibCheck off, has no diagnostics", async () => {
		expect(await typeCheckConsumer({ lib: ["es2022", "dom"] })).toEqual({
			code: 0,
			output: "",
		});
	}, 120_000);
});
