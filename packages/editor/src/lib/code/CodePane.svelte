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
	/** When the text was last printed, and the timer of a print waiting. */
	let printedAt = 0;
	let waiting: ReturnType<typeof setTimeout> | undefined;
	/** Whether any of the pane is on screen; hidden, its text isn't kept up to date. */
	let visible = $state(true);
	/** The least time between two prints of one target: a dragged value edits far more often. */
	const REPRINT_MS = 125;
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

	/** Replaces what differs, so the cursor and the scroll stay where they are. */
	function replaceText(text: string) {
		if (!view) return;
		const old = view.state.doc.toString();
		let from = 0;
		while (from < old.length && old[from] === text[from]) from++;
		let to = old.length;
		let end = text.length;
		while (to > from && end > from && old[to - 1] === text[end - 1]) {
			to--;
			end--;
		}
		if (from === to && from === end) return;
		view.dispatch({ changes: { from, to, insert: text.slice(from, end) } });
	}

	/** Whether the editor's text has edits the model hasn't got. */
	function hasUnsavedEdits(): boolean {
		return view !== undefined && view.state.doc.toString() !== printedText;
	}

	/** Prints `target` over the pane's text, unless that has unsaved edits. */
	function reprint(target: Target) {
		if (hasUnsavedEdits()) return;
		printedAt = performance.now();
		loaded = target;
		printedText = printTarget(target);
		replaceText(printedText);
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
		const shown = new IntersectionObserver((entries) => {
			visible = entries.at(-1)?.isIntersecting ?? visible;
		});
		shown.observe(host);
		return () => {
			shown.disconnect();
		};
	});

	$effect(() => {
		const parent = host;
		if (!parent || !visible) return;
		const target = currentTarget();
		// eslint-disable-next-line @typescript-eslint/no-unused-expressions -- the text follows every edit
		graph.contentRevision;
		untrack(() => {
			clearTimeout(waiting);
			if (!view) {
				loaded = target;
				printedText = printTarget(target);
				view = createView(parent, printedText);
				return;
			}
			const same = target.group === loaded.group && target.path.join() === loaded.path.join();
			const wait = same ? REPRINT_MS - (performance.now() - printedAt) : 0;
			if (wait > 0) {
				waiting = setTimeout(() => {
					reprint(target);
				}, wait);
			} else {
				reprint(target);
			}
		});
	});

	function createView(parent: HTMLElement, doc: string): EditorView {
		return new EditorView({
			parent,
			state: EditorState.create({
				doc,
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
	}

	onDestroy(() => {
		clearTimeout(waiting);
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
