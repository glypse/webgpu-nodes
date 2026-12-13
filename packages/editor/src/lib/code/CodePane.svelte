<script lang="ts">
	import { Button } from "$theme";
	import { autocompletion } from "@codemirror/autocomplete";
	import { javascript } from "@codemirror/lang-javascript";
	import { type Diagnostic, forceLinting, linter } from "@codemirror/lint";
	import { EditorState } from "@codemirror/state";
	import { EditorView, keymap } from "@codemirror/view";
	import {
		tsAutocompleteWorker,
		tsFacetWorker,
		tsHoverWorker,
		tsLinterWorker,
		tsSyncWorker,
	} from "@valtown/codemirror-ts";
	import { basicSetup } from "codemirror";
	import PlayIcon from "phosphor-svelte/lib/PlayIcon";
	import { onDestroy, onMount } from "svelte";

	import AreaHeader from "../components/AreaHeader.svelte";
	import { getGraphManager } from "../graph-manager.svelte";
	import { type CheckerClient, type RunnerClient, startChecker, startRunner } from "./client";
	import { SCRIPT_PATH } from "./protocol";
	import { createRunLoop, type RunLoop, type ScriptProblem } from "./run-loop";
	import { codeHighlight, codeTheme } from "./theme";

	let { areaId }: { areaId: string } = $props();

	/** A new group's starting script. */
	const TEMPLATE = `import { defineGroup, types } from "@webgpu-nodes/groups";

export default defineGroup(
	{ id: "my-group", label: "My group", category: "vector" },
	(g) => {
		// Inputs, operations and outputs go here.
	},
);
`;

	const graph = getGraphManager();

	const area = $derived(graph.screen.areas.find((a) => a.id === areaId));
	/** The group this pane edits, when it was opened on one. */
	const definition = $derived(area?.editor.type === "code" ? area.editor.definition : undefined);
	const title = $derived((definition && graph.definitionLabel(definition)) ?? "New group");

	let host: HTMLDivElement | undefined = $state();
	let view: EditorView | undefined;
	let checker: CheckerClient | undefined;
	let runner: RunnerClient | undefined;
	let loop: RunLoop | undefined;
	/** The problems of the latest run, shown inline by the linter below. */
	let problems = $state<ScriptProblem[]>([]);

	/** Builder errors from the latest run, at their lines. */
	const runProblems = linter((editor): Diagnostic[] => {
		const lines = editor.state.doc.lines;
		return problems.map((problem) => {
			const line = editor.state.doc.line(Math.min(problem.line + 1, lines));
			return { from: line.from, to: line.to, severity: "error", message: problem.message };
		});
	});

	function runNow() {
		if (view && loop) void loop.runNow(view.state.doc.toString());
	}

	onMount(() => {
		if (!host) return;
		const started = startChecker();
		const running = startRunner();
		checker = started;
		runner = running;
		const source = definition ? graph.definitionSource(definition) : undefined;
		loop = createRunLoop({
			strip: (text) => started.strip(text),
			run: (code) => running.run(code),
			commit: (groups, text) => {
				graph.importCodeGroups(groups, text);
			},
			report: (next) => {
				problems = next;
				if (view) forceLinting(view);
			},
		});
		view = new EditorView({
			parent: host,
			state: EditorState.create({
				doc: source ?? TEMPLATE,
				extensions: [
					basicSetup,
					javascript({ typescript: true }),
					codeTheme,
					codeHighlight,
					tsFacetWorker.of({ path: SCRIPT_PATH, worker: started.shape }),
					tsSyncWorker(),
					tsLinterWorker(),
					runProblems,
					autocompletion({ override: [tsAutocompleteWorker()] }),
					tsHoverWorker(),
					keymap.of([
						{
							key: "Mod-Enter",
							run: () => {
								runNow();
								return true;
							},
						},
					]),
					EditorView.updateListener.of((update) => {
						if (update.docChanged && loop) loop.edit(update.state.doc.toString());
					}),
				],
			}),
		});
	});

	onDestroy(() => {
		loop?.dispose();
		checker?.dispose();
		runner?.dispose();
		view?.destroy();
	});
</script>

<div class="flex h-full min-h-0 flex-col">
	<AreaHeader {areaId}>
		<span class="min-w-0 flex-1 truncate px-1 text-sm">{title}</span>
		<Button
			variant="ghost"
			size="xs"
			class="shrink-0 gap-1"
			title="Run (Ctrl/Cmd+Enter)"
			onclick={runNow}
		>
			<PlayIcon class="size-4" />
			Run
		</Button>
	</AreaHeader>
	<div bind:this={host} class="min-h-0 flex-1 overflow-hidden"></div>
	{#if problems.length > 0}
		<ul class="text-destructive max-h-24 overflow-auto border-t px-3 py-1 text-xs">
			{#each problems as problem, index (index)}
				<li>Line {problem.line + 1}: {problem.message}</li>
			{/each}
		</ul>
	{/if}
</div>
