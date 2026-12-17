<script lang="ts">
	import { ROOT_ID } from "$core";
	import { Button } from "$theme";
	import { autocompletion } from "@codemirror/autocomplete";
	import { forceLinting } from "@codemirror/lint";
	import { EditorState } from "@codemirror/state";
	import { EditorView, keymap } from "@codemirror/view";
	import { basicSetup } from "codemirror";
	import CheckIcon from "phosphor-svelte/lib/CheckIcon";
	import { onDestroy, untrack } from "svelte";

	import AreaHeader from "../components/AreaHeader.svelte";
	import { getGraphManager } from "../graph-manager.svelte";
	import {
		groupTextCompletionSource,
		groupTextDefinitions,
		groupTextHighlighting,
		groupTextHover,
		groupTextLinter,
	} from "./group-text";
	import { codeHighlight, codeTheme } from "./theme";

	let { areaId }: { areaId: string } = $props();

	/** What the text in the pane was printed from: a group, or the document at `path`. */
	type Target = { group?: string; path: string[] };

	const graph = getGraphManager();

	const area = $derived(graph.screen.areas.find((a) => a.id === areaId));
	/** The group this pane edits, when it was opened on one that still exists. */
	const group = $derived.by(() => {
		const ref = area?.editor.type === "code" ? area.editor.definition : undefined;
		return ref !== undefined && graph.definitionLabel(ref) !== undefined ? ref : undefined;
	});
	const title = $derived(
		group !== undefined
			? graph.definitionLabel(group)
			: graph.activeDefinitionRef === ROOT_ID
				? "Project"
				: (graph.definitionLabel(graph.activeDefinitionRef) ?? "Document"),
	);

	let host: HTMLDivElement | undefined = $state();
	let view: EditorView | undefined;
	/** The target the text was printed from. Checks, completions and applies go to it, not to the editor's path now. */
	let loaded: Target = { path: [] };
	/** The text as the model printed it last. The editor's text differs from it only by unsaved edits. */
	let printedText = "";

	function currentTarget(): Target {
		return group !== undefined ? { group, path: [] } : { path: [...graph.path] };
	}

	function printTarget(target: Target): string {
		return target.group !== undefined
			? graph.groupAsText(target.group)
			: graph.documentAsText(graph.definitionRefAt(target.path));
	}

	function replaceText(text: string) {
		if (!view) return;
		view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
	}

	/** Applies the editor's text to the model. Errors keep the text and show as diagnostics. */
	function applyNow() {
		if (!view) return;
		const answer = graph.groupTextApply(view.state.doc.toString(), loaded.path);
		if (!answer.ok) {
			forceLinting(view);
			return;
		}
		printedText = printTarget(loaded);
		replaceText(printedText);
	}

	$effect(() => {
		if (!host) return;
		const target = currentTarget();
		const text = printTarget(target);
		untrack(() => {
			if (!view) {
				loaded = target;
				printedText = text;
				view = new EditorView({
					parent: host,
					state: EditorState.create({
						doc: text,
						extensions: [
							basicSetup,
							codeTheme,
							codeHighlight,
							groupTextHighlighting,
							groupTextLinter(graph, () => loaded.path),
							groupTextHover(graph, () => loaded.path),
							groupTextDefinitions(graph, () => loaded.path),
							autocompletion({
								override: [groupTextCompletionSource(graph, () => loaded.path)],
							}),
							keymap.of([
								{
									key: "Mod-Enter",
									run: () => {
										applyNow();
										return true;
									},
								},
							]),
						],
					}),
				});
				return;
			}
			// Outside changes reprint the text only when the editor has no unsaved edits.
			if (view.state.doc.toString() !== printedText) return;
			loaded = target;
			printedText = text;
			if (view.state.doc.toString() !== text) replaceText(text);
		});
	});

	onDestroy(() => {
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
			title="Apply (Ctrl/Cmd+Enter)"
			onclick={applyNow}
		>
			<CheckIcon class="size-4" />
			Apply
		</Button>
	</AreaHeader>
	<div bind:this={host} class="min-h-0 flex-1 overflow-hidden"></div>
</div>
