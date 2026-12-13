import { afterAll, describe, expect, test } from "bun:test";
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	symlinkSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { GraphModel, type GroupsFile, unpackBundle } from "$core";

import { type GroupDefinition, libraryGroup } from "../src/index";

// The CLI runs from source, and the groups it imports resolve `@webgpu-nodes/groups` to source too.
const pkg = join(import.meta.dir, "..");
const cli = join(pkg, "src/cli.ts");
const fixtures = join(pkg, "test/fixtures");
const scratch = mkdtempSync(join(tmpdir(), "wgn-cli-"));

afterAll(() => {
	rmSync(scratch, { recursive: true, force: true });
});

type Run = { readonly code: number; readonly stdout: string; readonly stderr: string };

/** Runs `wgn` with `args` from the package, with `env` set over the environment. */
async function wgn(args: readonly string[], env: Record<string, string> = {}): Promise<Run> {
	const child = Bun.spawn([process.execPath, "--conditions=webgpu-nodes-source", cli, ...args], {
		cwd: pkg,
		env: { ...process.env, ...env },
		stdout: "pipe",
		stderr: "pipe",
	});
	const [stdout, stderr, code] = await Promise.all([
		new Response(child.stdout).text(),
		new Response(child.stderr).text(),
		child.exited,
	]);
	return { code, stdout, stderr };
}

/** A renderer a test may use: `WGN_MCP`, or a debug or release build in a cargo target. */
function rendererBinary(): string | undefined {
	const target = process.env.CARGO_TARGET_DIR;
	const candidates = [
		process.env.WGN_MCP,
		target && join(target, "debug", "webgpu-nodes-mcp"),
		target && join(target, "release", "webgpu-nodes-mcp"),
		join(pkg, "../core/target/debug/webgpu-nodes-mcp"),
		join(pkg, "../core/target/release/webgpu-nodes-mcp"),
	];
	return candidates.find((path): path is string => path !== undefined && existsSync(path));
}

/** The groups of a `.groups` file the CLI wrote. */
function groupsOf(path: string): GroupsFile {
	return JSON.parse(
		unpackBundle(new Uint8Array(readFileSync(path)), "groups").json,
	) as GroupsFile;
}

describe("wgn groups build", () => {
	test("the plan's Component Sum builds to a bundle that imports into a project", async () => {
		const out = join(scratch, "component-sum.groups");
		const run = await wgn(["groups", "build", join(fixtures, "component-sum.ts"), "-o", out]);
		expect(run.stderr).toBe("");
		expect(run.code).toBe(0);

		const [group] = groupsOf(out).groups;
		expect(group?.id.split("@")[0]).toBe("my-component-sum");
		const model = new GraphModel();
		const imported = model.apply({
			kind: "importGroups",
			args: { files: [groupsOf(out)] },
		}) as {
			ok: boolean;
			value: { imported: number };
		};
		expect(imported.ok).toBe(true);
		expect(imported.value.imported).toBe(1);
		const node = model.apply({
			kind: "addMenuEntry",
			args: { entry: { key: `group:${group?.id ?? ""}` }, position: { x: 0, y: 0 } },
		}) as string;
		expect(model.resolveNode(node)?.group?.definitionRef).toBe(group?.id);
	});

	test("a builder mistake exits 1 and names the file, line and failing call", async () => {
		const out = join(scratch, "broken.groups");
		const run = await wgn(["groups", "build", join(fixtures, "broken-op.ts"), "-o", out]);
		expect(run.code).toBe(1);
		expect(run.stderr).toMatch(/broken-op\.ts:\d+: op\("no-such-op"/);
		expect(run.stderr).toContain('no node type "no-such-op"');
		expect(existsSync(out)).toBe(false);
	});
});

describe("wgn check", () => {
	test("a project with a core error exits 1 and reports the diagnostic's code", async () => {
		const run = await wgn(["check", join(fixtures, "unknown-asset.json")]);
		expect(run.code).toBe(1);
		expect(run.stdout).toContain("error asset-unknown");
	});

	test("--json lists each diagnostic as data", async () => {
		const run = await wgn(["check", "--json", join(fixtures, "unknown-asset.json")]);
		expect(run.code).toBe(1);
		const problems = JSON.parse(run.stdout) as { severity: string; code: string }[];
		expect(problems.map((problem) => [problem.severity, problem.code])).toEqual([
			["error", "asset-unknown"],
		]);
	});

	test("source files with a valid group have no problems and exit 0", async () => {
		const run = await wgn(["check", join(fixtures, "component-sum.ts")]);
		expect(run.code).toBe(0);
		expect(run.stdout).toBe("No problems.\n");
	});

	test("a .groups bundle is checked as an imported project", async () => {
		const out = join(scratch, "checked.groups");
		await wgn(["groups", "build", join(fixtures, "component-sum.ts"), "-o", out]);
		expect((await wgn(["check", out])).code).toBe(0);
	});
});

describe("wgn groups ts", () => {
	test("a standard library group prints as TypeScript that builds back to the library's entry", async () => {
		const entry = libraryGroup("std-component-sum").entry;
		const printed = await wgn(["groups", "ts", entry.id]);
		expect(printed.code).toBe(0);
		expect(printed.stdout).toContain('from "@webgpu-nodes/groups"');

		// The script imports the package by name, so it runs from a folder that can resolve it.
		const folder = mkdtempSync(join(scratch, "roundtrip-"));
		mkdirSync(join(folder, "node_modules/@webgpu-nodes"), { recursive: true });
		symlinkSync(pkg, join(folder, "node_modules/@webgpu-nodes/groups"), "dir");
		const source = join(folder, "std-component-sum.ts");
		writeFileSync(source, printed.stdout);
		const out = join(folder, "std-component-sum.groups");
		const built = await wgn(["groups", "build", source, "-o", out]);
		expect(built.stderr).toBe("");
		expect(built.code).toBe(0);

		const rebuilt = groupsOf(out).groups[0];
		if (rebuilt === undefined) throw new Error("The rebuilt bundle holds no group.");
		expect(normalise(rebuilt)).toEqual(normalise(entry));
	});

	test("an unknown group reference exits 1", async () => {
		const run = await wgn(["groups", "ts", "no-such-group"]);
		expect(run.code).toBe(1);
		expect(run.stderr).toContain("no group");
	});
});

/** An entry with its node positions left out: the facade lays nothing out. */
function normalise(entry: GroupDefinition["entry"]): unknown {
	return {
		...entry,
		definition: {
			...entry.definition,
			nodes: entry.definition.nodes.map((node) => ({ ...node, position: { x: 0, y: 0 } })),
		},
	};
}

describe("wgn render", () => {
	test("without a renderer it says how to install one and exits 2", async () => {
		const run = await wgn(
			["render", join(fixtures, "unknown-asset.json"), "-o", join(scratch, "x.png")],
			{
				WGN_MCP: join(scratch, "missing-mcp"),
				PATH: "",
			},
		);
		expect(run.code).toBe(2);
		expect(run.stderr).toContain("cargo build --release -p mcp-server");
	});

	const binary = rendererBinary();
	test.skipIf(binary === undefined)("draws a project's frame as a PNG", async () => {
		const out = join(scratch, "scene.png");
		const project = join(pkg, "../core/src/scenes/default.json");
		const run = await wgn(["render", project, "-o", out, "--size", "320x180"], {
			WGN_MCP: binary ?? "",
		});
		expect(run.stderr).toBe("");
		expect(run.code).toBe(0);
		expect([...readFileSync(out).subarray(1, 4)]).toEqual([0x50, 0x4e, 0x47]);
	});
});
