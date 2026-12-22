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

	test("wgn builds group text to a .wggroups bundle", async () => {
		const out = join(scratch, "sum.wggroups");
		const result = await run([
			node ?? "node",
			join(dist, "cli.js"),
			"groups",
			"build",
			join(fixtures, "component-sum.wgn"),
			"-o",
			out,
		]);
		expect(result.stderr).toBe("");
		expect(result.code).toBe(0);
		// A zip file: a .wggroups bundle is one.
		expect([...readFileSync(out).subarray(0, 4)]).toEqual([0x50, 0x4b, 0x03, 0x04]);
	});

	test("a group text mistake exits 1 with the file and position under Node too", async () => {
		const result = await run([
			node ?? "node",
			join(dist, "cli.js"),
			"groups",
			"build",
			join(fixtures, "broken-op.wgn"),
			"-o",
			join(scratch, "broken.wggroups"),
		]);
		expect(result.code).toBe(1);
		expect(result.stderr).toMatch(/broken-op\.wgn:3:\d+ unknown-node/);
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
			const { buildGroups, groupsBundle } = await import(${JSON.stringify(join(dist, "index.js"))});
			const built = buildGroups('group node-check "Node Check" {\\n  in x: f32 "X"\\n  out y: f32 "Y" = sin(x)\\n}\\n');
			if (!built.ok) throw new Error(JSON.stringify(built.errors));
			const bytes = groupsBundle(built.entries);
			process.stdout.write(String(bytes[0]) + " " + String(bytes[1]) + " " + built.entries[0].id.split("@")[0]);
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
			`const m = await import(${JSON.stringify(join(dist, "index.js"))}); const built = m.buildGroups('group bun-check "Bun" {\\n  in x: f32\\n  out y: f32 = x\\n}\\n'); if (!built.ok) throw new Error("build failed"); process.stdout.write(built.entries[0].id.split("@")[0]);`,
		]);
		expect(result.stderr).toBe("");
		expect(result.stdout).toBe("bun-check");
	});
});
