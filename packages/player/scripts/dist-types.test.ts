import { describe, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

// The package's types must resolve without `$core`, which is private. These run over the built
// `dist/`: the `build` target runs first (project.json), and the tests skip when it is absent.
const player = join(import.meta.dir, "..");
const dist = join(player, "dist");
const built = existsSync(join(dist, "element.d.ts"));

describe.skipIf(!built)("built dist", () => {
	test("no file in dist mentions $core", async () => {
		const offenders: string[] = [];
		for await (const path of new Bun.Glob("**/*").scan({ cwd: dist, absolute: true })) {
			if ((await Bun.file(path).text()).includes("$core")) offenders.push(path);
		}
		expect(offenders).toEqual([]);
	});

	test("a consumer of element.d.ts type-checks with no paths mapping", async () => {
		const scratch = await mkdtemp(join(tmpdir(), "player-consumer-"));
		try {
			const element = join(dist, "element.js");
			await writeFile(
				join(scratch, "consumer.ts"),
				[
					`import type { PropsSchema, ShaderElement } from "${element}";`,
					"export const probe: [PropsSchema | undefined, ShaderElement | undefined] = [",
					"\tundefined,",
					"\tundefined,",
					"];",
					"",
				].join("\n"),
			);
			await writeFile(
				join(scratch, "tsconfig.json"),
				JSON.stringify({
					compilerOptions: {
						strict: true,
						noEmit: true,
						module: "esnext",
						moduleResolution: "bundler",
						target: "esnext",
						lib: ["esnext", "DOM", "DOM.Iterable"],
						types: [],
						skipLibCheck: false,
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
			expect({ code, output: stdout + stderr }).toEqual({ code: 0, output: "" });
		} finally {
			await rm(scratch, { recursive: true, force: true });
		}
	}, 120_000);
});
