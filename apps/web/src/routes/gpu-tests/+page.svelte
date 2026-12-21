<script lang="ts">
	import type { GraphProject } from "$core";
	import { type NodeFixture, nodeFixtures, NodeTableSchema } from "$core/testing";
	import {
		type BackendKind,
		type CodegenMode,
		type GpuFixtureFiles,
		measureGpuFixture,
		parseGpuFixture,
		runGpuFixture,
		TestGpu,
	} from "$runtime/gpu-tests";
	import { onMount } from "svelte";
	import { SvelteMap } from "svelte/reactivity";

	type Backend = { kind: BackendKind; label: string };
	/** A row of the table, before its position is known. */
	type Draft = {
		name: string;
		backend: Backend;
		run?: (gpu: TestGpu) => Promise<string>;
		/** Set instead of `run` when the backend doesn't check this row. */
		skipped?: string;
	};
	type Row = Draft & { index: number };
	type Result = {
		state: "waiting" | "running" | "passed" | "failed" | "skipped" | "unavailable";
		/** The reason for "failed", "skipped" or "unavailable"; the summary for "passed". */
		detail: string;
	};
	const BACKENDS: Backend[] = [
		{ kind: "webgpu", label: "WebGPU" },
		{ kind: "webgl2", label: "WebGL2" },
	];
	/** Node tables run three ways: the editor's uniforms, literals unfolded, and folded in the shader. */
	const CODEGEN_MODES: CodegenMode[] = ["uniforms", "literals", "folded"];

	// The repo's fixtures folder, five levels up from this page.
	const FIXTURE_PATH = /fixtures\/gpu\/([^/]+)\/(.+)$/;
	const NODE_PATH = /fixtures\/nodes\/([^/]+)\.json$/;
	const DATA_FILES = new Set(["project.json", "expect.json"]);
	const projectGlob = import.meta.glob<GraphProject>(
		"../../../../../fixtures/gpu/*/project.json",
		{ eager: true, import: "default" },
	);
	const expectGlob = import.meta.glob<unknown>("../../../../../fixtures/gpu/*/expect.json", {
		eager: true,
		import: "default",
	});
	// Not inlined: the page's CSP doesn't let it fetch `data:` URLs.
	const assetGlob = import.meta.glob<string>("../../../../../fixtures/gpu/**/*", {
		eager: true,
		query: "?url&no-inline",
		import: "default",
	});

	function split(path: string): { folder: string; file: string } {
		const match = FIXTURE_PATH.exec(path);
		if (!match) throw new Error(`not a fixture file: ${path}`);
		return { folder: match[1] ?? "", file: match[2] ?? "" };
	}

	function messageOf(error: unknown): string {
		return error instanceof Error ? error.message : String(error);
	}

	const projects = new SvelteMap<string, GraphProject>();
	for (const [path, project] of Object.entries(projectGlob))
		projects.set(split(path).folder, project);
	const expects = new SvelteMap<string, unknown>();
	for (const [path, json] of Object.entries(expectGlob)) expects.set(split(path).folder, json);
	const assetUrls = Object.entries(assetGlob).flatMap(([path, url]) => {
		const { folder, file } = split(path);
		return DATA_FILES.has(file) ? [] : [{ folder, file, url }];
	});

	const nodeGlob = import.meta.glob<unknown>("../../../../../fixtures/nodes/*.json", {
		eager: true,
		import: "default",
	});

	/** Runs the fixtures in turn; a fixture that fails is named in the failure. */
	async function runFixtures(
		gpu: TestGpu,
		fixtures: NodeFixture[],
		mode: CodegenMode,
	): Promise<string> {
		const failures: string[] = [];
		let maxError = 0;
		for (const fixture of fixtures) {
			try {
				const measured = await measureGpuFixture(
					gpu,
					{
						project: fixture.project,
						expect: fixture.gpu,
						files: new Map(),
					},
					mode,
				);
				maxError = Math.max(maxError, measured.maxError);
			} catch (error) {
				failures.push(`${fixture.name}: ${messageOf(error)}`);
			}
		}
		if (failures.length > 0) {
			throw new Error(
				`${String(failures.length)} of ${String(fixtures.length)} failed: ${failures.join("; ")}`,
			);
		}
		const shown = String(Number(maxError.toPrecision(1)));
		return `${String(fixtures.length)} checked, max error ${shown}`;
	}

	/**
	 * A table's rows: one per backend and codegen mode that checks any of its
	 * fixtures, running those it checks there.
	 * Each fixture a backend exempts is a row of its own, skipped with the reason.
	 */
	async function nodeRows(file: string, json: unknown): Promise<Draft[]> {
		const name = `node: ${file}`;
		const failing = (message: string): Draft[] =>
			BACKENDS.map((backend) => ({
				name,
				backend,
				run: () => Promise.reject(new Error(message)),
			}));
		const parsed = await NodeTableSchema["~standard"].validate(json);
		if (parsed.issues) return failing(parsed.issues.map((issue) => issue.message).join("; "));
		const table = parsed.value;
		if (table.node !== file) return failing(`the table is for "${table.node}", not "${file}"`);
		if (table.skip !== undefined) {
			const reason = table.skip;
			return BACKENDS.map((backend) => ({ name, backend, skipped: reason }));
		}

		let fixtures: NodeFixture[];
		try {
			fixtures = nodeFixtures(table);
		} catch (error) {
			return failing(messageOf(error));
		}
		const drafts: Draft[] = [];
		for (const mode of CODEGEN_MODES) {
			const modeName = `${name} (${mode})`;
			for (const backend of BACKENDS) {
				const checked = fixtures.filter(
					(fixture) => fixture.backends[backend.kind] === undefined,
				);
				if (checked.length > 0) {
					drafts.push({
						name: modeName,
						backend,
						run: (gpu) => runFixtures(gpu, checked, mode),
					});
				}
			}
			for (const fixture of fixtures) {
				for (const backend of BACKENDS) {
					const reason = fixture.backends[backend.kind];
					if (reason !== undefined) {
						drafts.push({
							name: `node: ${fixture.name} (${mode})`,
							backend,
							skipped: reason,
						});
					}
				}
			}
		}
		return drafts;
	}

	const loads = new SvelteMap<string, Promise<GpuFixtureFiles>>();

	/** Parsed and fetched once per fixture, when it first runs. */
	function loadFixture(folder: string): Promise<GpuFixtureFiles> {
		let load = loads.get(folder);
		if (!load) {
			load = fetchFixture(folder);
			loads.set(folder, load);
		}
		return load;
	}

	async function fetchFixture(folder: string): Promise<GpuFixtureFiles> {
		const project = projects.get(folder);
		const json = expects.get(folder);
		if (!project || json === undefined) {
			throw new Error(`fixture "${folder}" needs project.json and expect.json`);
		}
		const expect = await parseGpuFixture(json);
		const files = new SvelteMap<string, Blob>();
		await Promise.all(
			assetUrls
				.filter((asset) => asset.folder === folder)
				.map(async ({ file, url }) => {
					const response = await fetch(url);
					if (!response.ok) throw new Error(`could not fetch "${file}" of "${folder}"`);
					files.set(file, await response.blob());
				}),
		);
		return { project, expect, files };
	}

	/** The reason a fixture's expect.json gives for a backend not checking it, if it does. */
	function exemptionOf(folder: string, kind: BackendKind): string | undefined {
		const json = expects.get(folder);
		if (typeof json !== "object" || json === null || !("backends" in json)) return undefined;
		const backends = json.backends;
		if (typeof backends !== "object" || backends === null || !(kind in backends))
			return undefined;
		const reason = backends[kind as keyof typeof backends];
		return typeof reason === "string" ? reason : undefined;
	}

	const folders = [...projects.keys()].sort();
	const nodeTables = Object.entries(nodeGlob)
		.map(([path, json]) => ({ name: NODE_PATH.exec(path)?.[1] ?? path, json }))
		.sort((a, b) => a.name.localeCompare(b.name));

	/** Every row, in test order: each test's WebGPU row is followed by its WebGL2 row. */
	async function buildDrafts(): Promise<Draft[]> {
		const folderDrafts: Draft[] = folders.flatMap((folder) =>
			BACKENDS.map((backend): Draft => {
				const skipped = exemptionOf(folder, backend.kind);
				return skipped !== undefined
					? { name: `fixture: ${folder}`, backend, skipped }
					: {
							name: `fixture: ${folder}`,
							backend,
							run: async (gpu: TestGpu) =>
								runGpuFixture(gpu, await loadFixture(folder)),
						};
			}),
		);
		const nodeDrafts = await Promise.all(
			nodeTables.map(({ name, json }) => nodeRows(name, json)),
		);
		return [...folderDrafts, ...nodeDrafts.flat()];
	}

	let visible = $state<Row[]>([]);
	let results = $state<Result[]>([]);
	let ready = $state(false);
	let problem = $state("");

	const tally = $derived(
		BACKENDS.map(({ kind, label }) => {
			const rows = visible.filter((row) => row.backend.kind === kind);
			const count = (state: Result["state"]) =>
				rows.filter(({ index }) => results[index]?.state === state).length;
			return {
				label,
				passed: count("passed"),
				failed: count("failed"),
				skipped: count("skipped"),
				unavailable: count("unavailable"),
				done: rows.every(({ index }) => {
					const state = results[index]?.state;
					return (
						state === "passed" ||
						state === "failed" ||
						state === "skipped" ||
						state === "unavailable"
					);
				}),
			};
		}),
	);
	const done = $derived(ready && tally.every((t) => t.done));

	const COLORS = {
		waiting: "text-muted-foreground",
		running: "text-muted-foreground",
		passed: "text-foreground",
		failed: "text-destructive",
		skipped: "text-muted-foreground",
		unavailable: "text-muted-foreground",
	};

	/** A cell's text: the state, then the reason it failed, was skipped or is unavailable. */
	function stateText({ state, detail }: Result): string {
		if (state === "failed") return `failed: ${detail}`;
		if (state === "skipped") return `skipped: ${detail}`;
		if (state === "unavailable") return `unavailable: ${detail}`;
		return state;
	}

	onMount(() => {
		let left = false;
		const run = async () => {
			// `page.url` has no query in dev, since the layout is prerendered.
			const query = new URLSearchParams(location.search);
			const only = (query.get("only") ?? "").toLowerCase();
			const backendOnly = query.get("backend");
			const drafts = (await buildDrafts()).filter(
				({ name, backend }) =>
					name.toLowerCase().includes(only) &&
					(backendOnly === null || backend.kind === backendOnly),
			);
			visible = drafts.map((draft, index) => ({ ...draft, index }));
			results = visible.map(() => ({ state: "waiting", detail: "" }));
			ready = true;
			for (const { kind } of BACKENDS) {
				const rows = visible.filter((row) => row.backend.kind === kind);
				if (rows.length === 0) continue;
				let gpu: TestGpu;
				try {
					gpu = await TestGpu.create(kind);
				} catch (error) {
					for (const { index } of rows) {
						results[index] = { state: "unavailable", detail: messageOf(error) };
					}
					continue;
				}
				try {
					for (const { index, skipped, run } of rows) {
						if (left) return;
						if (skipped !== undefined) {
							results[index] = { state: "skipped", detail: skipped };
							continue;
						}
						results[index] = { state: "running", detail: "" };
						try {
							results[index] = { state: "passed", detail: (await run?.(gpu)) ?? "" };
						} catch (error) {
							results[index] = { state: "failed", detail: messageOf(error) };
						}
					}
				} finally {
					gpu.destroy();
				}
			}
		};
		run().catch((error: unknown) => {
			problem = messageOf(error);
		});
		return () => {
			left = true;
		};
	});
</script>

<svelte:head><title>GPU tests</title></svelte:head>

<main class="flex flex-col gap-4 p-10">
	<h1 class="text-lg font-medium">
		GPU tests:
		{#if problem}
			{problem}
		{:else if done}
			{tally
				.map(
					(t) =>
						`${t.label} ${String(t.passed)} passed, ${String(t.failed)} failed, ${String(t.skipped)} skipped, ${String(t.unavailable)} unavailable`,
				)
				.join("; ")}
		{:else}
			running…
		{/if}
	</h1>
	<table class="w-fit text-sm">
		<tbody>
			{#each visible as { name, backend, index } (index)}
				{@const result = results[index] ?? { state: "waiting", detail: "" }}
				<tr class="border-b align-top {COLORS[result.state]}">
					<td class="py-1 pr-6">{name}</td>
					<td class="py-1 pr-6">{backend.label}</td>
					<td class="max-w-xl py-1 pr-6 wrap-anywhere">{stateText(result)}</td>
					<td class="max-w-xl py-1 wrap-anywhere tabular-nums">
						{result.state === "passed" ? result.detail : ""}
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
</main>
