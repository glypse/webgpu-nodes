/**
 * Adds to Nx what it can't see by itself: a project per Rust crate, with a cached
 * `test-rust` target, and a cached target per UI test file.
 *
 * A crate's dependencies come from its Cargo.toml. Files its tests read outside its
 * own folder can't be found that way, so its Cargo.toml lists them:
 *
 *     [package.metadata.nx]
 *     inputs = ["fixtures/gpu/**"]   # from the repository's root
 *     outputs = ["packages/core/src/generated"]
 *     env = ["GPU_TESTS_ALL"]        # environment variables the tests read
 *     runtime = ["bun tools/os-version.ts"]  # commands whose output the tests depend on
 *
 * What a single UI test reads besides the app is listed the same way, in the app's
 * project.json: `"metadata": { "uiTestInputs": { "<file>": [inputs] } }`.
 */
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { basename, dirname, relative, resolve, sep } from "node:path";

import {
	type CreateDependencies,
	type CreateNodes,
	DependencyType,
	type TargetConfiguration,
} from "nx/src/devkit-exports";

const CARGO_WORKSPACE = "packages/core";

/** A path under the workspace root with `/` separators, which Nx takes on every platform. */
function workspaceRelative(workspaceRoot: string, path: string): string {
	return relative(workspaceRoot, path).split(sep).join("/");
}

type CargoPackage = {
	name: string;
	manifest_path: string;
	dependencies: { path?: string }[];
	metadata: {
		nx?: { inputs?: string[]; outputs?: string[]; env?: string[]; runtime?: string[] };
	} | null;
};

function cargoPackages(workspaceRoot: string): CargoPackage[] {
	const out = execFileSync(
		"cargo",
		["metadata", "--no-deps", "--offline", "--format-version=1"],
		{
			cwd: resolve(workspaceRoot, CARGO_WORKSPACE),
			encoding: "utf8",
			maxBuffer: 64 * 1024 * 1024,
		},
	);
	return (JSON.parse(out) as { packages: CargoPackage[] }).packages;
}

function testRust({ name, metadata }: CargoPackage): TargetConfiguration {
	const extra = metadata?.nx;
	return {
		executor: "nx:run-commands",
		cache: true,
		// Cargo locks the target folder and nextest already uses every core.
		parallelism: false,
		inputs: [
			"{projectRoot}/**/*",
			"^rust-src",
			"cargo-workspace",
			"{workspaceRoot}/tools/check-test-times.ts",
			...(extra?.inputs ?? []).map((path) => `{workspaceRoot}/${path}`),
			...(extra?.env ?? []).map((env) => ({ env })),
			...(extra?.runtime ?? []).map((runtime) => ({ runtime })),
		],
		outputs: (extra?.outputs ?? []).map((path) => `{workspaceRoot}/${path}`),
		options: {
			// The whole workspace is selected, then filtered: `-p` would resolve other features for
			// shared dependencies and compile them, and every crate above them, a second time.
			// Double quotes: Windows' cmd doesn't strip single ones.
			// The script runs the command, exits with its code, and prints its warnings last.
			command: `bun ../../tools/check-test-times.ts cargo nextest run --workspace --no-fail-fast --no-tests=pass -E "package(=${name})"`,
			cwd: CARGO_WORKSPACE,
		},
	};
}

type Inputs = NonNullable<TargetConfiguration["inputs"]>;
type AppProject = { metadata?: { uiTestInputs?: Record<string, Inputs> } };

/** Under an app, ignored by Git, so it never counts as one of the app's inputs. */
const UI_TIMES = "test-results/ui-times";

/** Nx's `parallel` as nx.json sets it; a `--parallel` of a run overrides it through NX_PARALLEL. */
function nxParallel(root: string): number {
	const { parallel } = JSON.parse(readFileSync(resolve(root, "nx.json"), "utf8")) as {
		parallel?: number;
	};
	return parallel ?? 3;
}

function uiTests(
	root: string,
	app: string,
	files: readonly string[],
): Record<string, TargetConfiguration> {
	const project = JSON.parse(readFileSync(resolve(app, "project.json"), "utf8")) as AppProject;
	const extra = project.metadata?.uiTestInputs ?? {};
	const targets: Record<string, TargetConfiguration> = {};
	for (const file of files) {
		const name = basename(file, ".ui.ts");
		targets[`ui-test-${name}`] = {
			executor: "nx:run-commands",
			cache: true,
			dependsOn: ["build", "player:build", "player:build-inline"],
			inputs: [
				"default",
				...files
					.filter((other) => other !== file)
					.map((other) => `!{projectRoot}/ui-tests/${basename(other)}`),
				"^production",
				"core-binary",
				"fixtures",
				...(extra[name] ?? []),
			],
			// What the run took is a declared output, so a cached run still counts with its time.
			outputs: [`{projectRoot}/${UI_TIMES}/${name}.json`],
			options: {
				command: `bun ../../tools/check-test-times.ts time ${UI_TIMES}/${name}.json bun test ./ui-tests/${basename(file)}`,
				cwd: "{projectRoot}",
			},
		};
	}
	// The files run at once, as many as Nx runs tasks at a time: one that takes more than its
	// share bounds the run, and the warning says so. Never cached, so the warning is always printed.
	const names = Object.keys(targets).map((target) => target.slice("ui-test-".length));
	targets["ui-test"] = {
		executor: "nx:run-commands",
		cache: false,
		dependsOn: Object.keys(targets),
		options: {
			command: `bun ../../tools/check-test-times.ts ui ${UI_TIMES} ${String(nxParallel(root))} ${names.join(" ")}`,
			cwd: "{projectRoot}",
		},
	};
	return targets;
}

export const createNodes: CreateNodes = [
	`{${CARGO_WORKSPACE}/crates/*/Cargo.toml,apps/*/ui-tests/*.ui.ts}`,
	(files, _options, { workspaceRoot }) => {
		const results: Awaited<ReturnType<CreateNodes[1]>> = [];
		if (files.some((file) => file.endsWith("Cargo.toml"))) {
			for (const crate of cargoPackages(workspaceRoot)) {
				const manifest = workspaceRelative(workspaceRoot, crate.manifest_path);
				const root = dirname(manifest);
				results.push([
					manifest,
					{
						projects: {
							[root]: {
								name: crate.name,
								projectType: "library",
								tags: ["rust"],
								// TypeScript packages depend on the WebAssembly a crate builds to, not on its source.
								namedInputs: { production: [] },
								targets: { "test-rust": testRust(crate) },
							},
						},
					},
				]);
			}
		}
		const byApp = Map.groupBy(
			files.filter((file) => file.endsWith(".ui.ts")),
			(file) => dirname(dirname(file)),
		);
		for (const [root, tests] of byApp) {
			results.push([
				tests[0] ?? root,
				{
					projects: {
						[root]: {
							targets: uiTests(workspaceRoot, resolve(workspaceRoot, root), tests),
						},
					},
				},
			]);
		}
		return results;
	},
];

export const createDependencies: CreateDependencies = (_options, { workspaceRoot, projects }) => {
	const byRoot = new Map(Object.entries(projects).map(([name, { root }]) => [root, name]));
	return cargoPackages(workspaceRoot).flatMap((crate) => {
		const sourceFile = workspaceRelative(workspaceRoot, crate.manifest_path);
		const targets = new Set(
			crate.dependencies.flatMap(({ path }) => {
				const name = path && byRoot.get(workspaceRelative(workspaceRoot, path));
				return name ? [name] : [];
			}),
		);
		return [...targets].map((target) => ({
			source: crate.name,
			target,
			sourceFile,
			type: DependencyType.static,
		}));
	});
};
