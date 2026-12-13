import { afterAll, describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// The built package, run by Node (the `wgn` binary's runtime for users without Bun). Skipped
// when there is no `dist/` (run the `build` target first) or no `node` on PATH.
const pkg = join(import.meta.dir, "..");
const dist = join(pkg, "dist");
const fixtures = join(pkg, "test/fixtures");
const node = Bun.which("node");
const built = existsSync(join(dist, "cli.js")) && existsSync(join(dist, "index.js"));
const scratch = mkdtempSync(join(tmpdir(), "wgn-node-"));

afterAll(() => {
	rmSync(scratch, { recursive: true, force: true });
});

async function run(command: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
	const child = Bun.spawn(command, { cwd: pkg, stdout: "pipe", stderr: "pipe" });
	const [stdout, stderr, code] = await Promise.all([
		new Response(child.stdout).text(),
		new Response(child.stderr).text(),
		child.exited,
	]);
	return { code, stdout, stderr };
}

const runnable = node !== null && built;

describe.skipIf(!runnable)("the built package under Node", () => {
	test("Node 22 or later runs it", async () => {
		const version = (await run([node ?? "node", "-p", "process.versions.node"])).stdout.trim();
		expect(Number(version.split(".")[0])).toBeGreaterThanOrEqual(22);
	});

	test("wgn builds TypeScript groups to a .groups bundle", async () => {
		const out = join(scratch, "sum.groups");
		const result = await run([
			node ?? "node",
			join(dist, "cli.js"),
			"groups",
			"build",
			join(fixtures, "component-sum.ts"),
			"-o",
			out,
		]);
		expect(result.stderr).toBe("");
		expect(result.code).toBe(0);
		// A zip file: a .groups bundle is one.
		expect([...readFileSync(out).subarray(0, 4)]).toEqual([0x50, 0x4b, 0x03, 0x04]);
	});

	test("a builder mistake exits 1 with the file and line under Node too", async () => {
		const result = await run([
			node ?? "node",
			join(dist, "cli.js"),
			"groups",
			"build",
			join(fixtures, "broken-op.ts"),
			"-o",
			join(scratch, "broken.groups"),
		]);
		expect(result.code).toBe(1);
		expect(result.stderr).toMatch(/broken-op\.ts:\d+: op\("no-such-op"/);
	});

	test("wgn check reports a core diagnostic and exits 1", async () => {
		const result = await run([
			node ?? "node",
			join(dist, "cli.js"),
			"check",
			join(fixtures, "unknown-asset.json"),
		]);
		expect(result.code).toBe(1);
		expect(result.stdout).toContain("error asset-unknown");
	});

	test("the library imports in Node and builds a group with the core", async () => {
		const script = `
			const { defineGroup, types, groupsBundle } = await import(${JSON.stringify(join(dist, "index.js"))});
			const group = defineGroup({ id: "node-check", label: "Node Check", category: "vector" }, (g) => {
				const x = g.input("x", { type: types.f32, label: "X" });
				g.output("y", g.op("sin", x), { type: types.f32, label: "Y" });
			});
			const bytes = groupsBundle([group]);
			process.stdout.write(String(bytes[0]) + " " + String(bytes[1]) + " " + group.entry.id.split("@")[0]);
		`;
		const result = await run([node ?? "node", "--input-type=module", "-e", script]);
		expect(result.stderr).toBe("");
		expect(result.stdout).toBe("80 75 node-check");
	});
});

describe.skipIf(!built)("the built library under Bun", () => {
	test("imports and builds a group", async () => {
		const result = await run([
			process.execPath,
			"-e",
			`const m = await import(${JSON.stringify(join(dist, "index.js"))}); process.stdout.write(m.defineGroup({ id: "bun-check", label: "Bun", category: "vector" }, (g) => { g.output("y", g.input("x", { type: m.types.f32 }), { type: m.types.f32 }); }).entry.id.split("@")[0]);`,
		]);
		expect(result.stderr).toBe("");
		expect(result.stdout).toBe("bun-check");
	});
});
