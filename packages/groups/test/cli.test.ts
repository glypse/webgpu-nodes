import { afterAll, describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { GraphModel, type GroupsFile, standardLibrary, unpackBundle } from "$core";
import { executable } from "$core/host";

import { printGroup } from "../src/index";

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
		target && join(target, "debug", executable("webgpu-nodes-mcp")),
		target && join(target, "release", executable("webgpu-nodes-mcp")),
		join(pkg, "../core/target/debug", executable("webgpu-nodes-mcp")),
		join(pkg, "../core/target/release", executable("webgpu-nodes-mcp")),
	];
	return candidates.find((path): path is string => path !== undefined && existsSync(path));
}

/** The groups of a `.wggroups` file the CLI wrote. */
function groupsOf(path: string): GroupsFile {
	return JSON.parse(
		unpackBundle(new Uint8Array(readFileSync(path)), "groups").json,
	) as GroupsFile;
}

describe("wgn groups build", () => {
	test("the Component Sum group text builds to a bundle that imports into a project", async () => {
		const out = join(scratch, "component-sum.wggroups");
		const run = await wgn(["groups", "build", join(fixtures, "component-sum.wgn"), "-o", out]);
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

	test("a file calls the groups of the files before it, in command order", async () => {
		const out = join(scratch, "both.wggroups");
		const run = await wgn([
			"groups",
			"build",
			join(fixtures, "component-sum.wgn"),
			join(fixtures, "double-sum.wgn"),
			"-o",
			out,
		]);
		expect(run.code).toBe(0);
		expect(groupsOf(out).groups.map((group) => group.id.split("@")[0])).toEqual([
			"my-component-sum",
			"my-double-sum",
		]);
	});

	test("the same file in the wrong order is an unknown node and exits 1", async () => {
		const out = join(scratch, "reversed.wggroups");
		const run = await wgn([
			"groups",
			"build",
			join(fixtures, "double-sum.wgn"),
			join(fixtures, "component-sum.wgn"),
			"-o",
			out,
		]);
		expect(run.code).toBe(1);
		expect(run.stderr).toMatch(/double-sum\.wgn:\d+:\d+ unknown-node: /);
		expect(existsSync(out)).toBe(false);
	});

	test("a group text mistake exits 1 with file, line, column and code, and writes nothing", async () => {
		const out = join(scratch, "broken.wggroups");
		const run = await wgn(["groups", "build", join(fixtures, "broken-op.wgn"), "-o", out]);
		expect(run.code).toBe(1);
		expect(run.stderr).toMatch(/broken-op\.wgn:3:\d+ unknown-node: no node "no_such_node"/);
		expect(existsSync(out)).toBe(false);
	});

	test("an accepted spelling builds, and its note prints as a warning", async () => {
		const out = join(scratch, "accepted.wggroups");
		const run = await wgn([
			"groups",
			"build",
			join(fixtures, "accepted-spelling.wgn"),
			"-o",
			out,
		]);
		expect(run.code).toBe(0);
		expect(run.stderr).toMatch(/accepted-spelling\.wgn:\d+:\d+ warning: .*\.xyz/);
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

	test("group text files with a valid group have no problems and exit 0", async () => {
		const run = await wgn(["check", join(fixtures, "component-sum.wgn")]);
		expect(run.code).toBe(0);
		expect(run.stdout).toBe("No problems.\n");
	});

	test("a .wggroups bundle is checked as an imported project", async () => {
		const out = join(scratch, "checked.wggroups");
		await wgn(["groups", "build", join(fixtures, "component-sum.wgn"), "-o", out]);
		expect((await wgn(["check", out])).code).toBe(0);
	});
});

describe("wgn groups print", () => {
	test("a standard library group prints as group text", async () => {
		const luma = standardLibrary.find((entry) => entry.id === "std-luma");
		const printed = await wgn(["groups", "print", luma?.ref ?? "std-luma"]);
		expect(printed.code).toBe(0);
		expect(printed.stdout).toContain("group std-luma");
		expect(printed.stdout).toContain("in rgb: vec3f");
	});

	test("a built group prints back as the text that builds it", async () => {
		const out = join(scratch, "printed.wggroups");
		await wgn(["groups", "build", join(fixtures, "component-sum.wgn"), "-o", out]);
		const [group] = groupsOf(out).groups;
		if (group === undefined) throw new Error("The bundle holds no group.");
		const text = printGroup(group.id, [group]);
		const rebuilt = join(scratch, "printed.wgn");
		writeFileSync(rebuilt, `${text}\n`);
		const again = join(scratch, "again.wggroups");
		const built = await wgn(["groups", "build", rebuilt, "-o", again]);
		expect(built.stderr).toBe("");
		expect(built.code).toBe(0);
		const rebuiltGroup = groupsOf(again).groups[0];
		if (rebuiltGroup === undefined) throw new Error("The rebuilt bundle holds no group.");
		expect(printGroup(rebuiltGroup.id, [rebuiltGroup])).toBe(text);
	});

	test("an unknown group reference exits 1", async () => {
		const run = await wgn(["groups", "print", "no-such-group"]);
		expect(run.code).toBe(1);
		expect(run.stderr).toContain("no group");
	});
});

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
	test.skipIf(binary === undefined)(
		"draws a project's frame as a PNG",
		async () => {
			const out = join(scratch, "scene.png");
			const project = join(pkg, "../core/src/scenes/default.json");
			const run = await wgn(["render", project, "-o", out, "--size", "320x180"], {
				WGN_MCP: binary ?? "",
			});
			expect(run.stderr).toBe("");
			expect(run.code).toBe(0);
			expect([...readFileSync(out).subarray(1, 4)]).toEqual([0x50, 0x4e, 0x47]);
			// The first run of a newly built renderer takes seconds: the system checks the
			// executable before it starts, and the GPU compiles the shaders.
		},
		30_000,
	);
});
