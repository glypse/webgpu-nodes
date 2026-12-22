<script lang="ts">
	import { customSockets, type NodeData } from "$core";
	import { Button, Popover, ToggleGroup } from "$theme";
	import PlugsIcon from "phosphor-svelte/lib/PlugsIcon";

	import { getGraphManager } from "../../graph-manager.svelte";
	import { KEPT_ITEM_TYPES } from "../../utils";
	import DispatchSettings from "../DispatchSettings.svelte";
	import ItemsWidget from "./ItemsWidget.svelte";
	import SocketsEditor from "./SocketsEditor.svelte";

	let { id, data, disabled }: { id: string; data: NodeData; disabled: boolean } = $props();

	const graph = getGraphManager();
	/** A Custom Compute node: its outputs are textures and buffers held as items, and it dispatches. */
	const compute = $derived(graph.resolveNode(id)?.type === "custom-compute");
	const items = $derived(data.items ?? graph.getRenderItems(id));

	/** Typing recompiles the shader only once it pauses. */
	const COMMIT_DELAY_MS = 400;

	/** The body, or the module code that its function can use. */
	type Part = "code" | "module";
	const PARTS: Record<Part, { label: string; aria: string }> = {
		code: { label: "Body", aria: "WGSL code" },
		module: { label: "Module", aria: "WGSL module code" },
	};

	let part = $state<Part>("code");
	let drafts = $state<Record<Part, string | null>>({ code: null, module: null });
	let timer: ReturnType<typeof setTimeout> | undefined;
	const text = $derived(drafts[part] ?? (part === "code" ? data.code : data.module) ?? "");
	const sockets = $derived(customSockets(data));

	function commit() {
		clearTimeout(timer);
		const draft = drafts[part];
		if (draft === null) return;
		graph.apply(
			part === "code"
				? { kind: "setCustomCode", args: { nodeId: id, code: draft } }
				: { kind: "setCustomModule", args: { nodeId: id, module: draft } },
		);
		drafts[part] = null;
	}

	function choose(next: string) {
		if (next !== "code" && next !== "module") return;
		commit();
		part = next;
	}

	function handleInput(e: Event & { currentTarget: HTMLTextAreaElement }) {
		drafts[part] = e.currentTarget.value;
		clearTimeout(timer);
		timer = setTimeout(commit, COMMIT_DELAY_MS);
	}

	// Tab indents rather than leaving the editor.
	function handleKeydown(e: KeyboardEvent & { currentTarget: HTMLTextAreaElement }) {
		if (e.key !== "Tab" || e.shiftKey) return;
		e.preventDefault();
		const area = e.currentTarget;
		const { selectionStart, selectionEnd, value } = area;
		area.value = `${value.slice(0, selectionStart)}\t${value.slice(selectionEnd)}`;
		area.selectionStart = area.selectionEnd = selectionStart + 1;
		area.dispatchEvent(new Event("input", { bubbles: true }));
	}

	const outputs = $derived(compute ? items : sockets.outputs);
	const signature = $derived(
		`(${sockets.inputs.map((s) => s.label).join(", ")}) → ${outputs.map((s) => s.label).join(", ") || "nothing"}`,
	);
</script>

<div class="flex flex-col gap-1 px-2 py-1">
	<div class="flex items-center gap-1">
		<ToggleGroup.Root
			type="single"
			size="sm"
			value={part}
			onValueChange={choose}
			class="nodrag"
		>
			{#each Object.entries(PARTS) as [value, { label }] (value)}
				<ToggleGroup.Item {value}>{label}</ToggleGroup.Item>
			{/each}
		</ToggleGroup.Root>
		<span class="text-muted-foreground min-w-0 flex-1 truncate text-xs" title={signature}>
			{signature}
		</span>
		<Popover.Root>
			<Popover.Trigger>
				{#snippet child({ props })}
					<Button
						{...props}
						variant="ghost"
						size="icon-xs"
						class="nodrag"
						title="Edit sockets"
						{disabled}
					>
						<PlugsIcon />
					</Button>
				{/snippet}
			</Popover.Trigger>
			<Popover.Content
				class="max-h-[var(--bits-floating-available-height)] w-96 overflow-y-auto"
				align="end"
			>
				{#if compute}
					<div class="flex flex-col gap-4">
						<SocketsEditor
							{id}
							{sockets}
							sides={["inputs"]}
							inputTypes={KEPT_ITEM_TYPES}
							{disabled}
						/>
						<div class="flex flex-col gap-1.5">
							<div class="flex flex-col">
								<span class="text-sm font-medium">Outputs</span>
								<span class="text-muted-foreground text-xs">
									A texture is written one texel per invocation; a buffer is the
									code's to write as WGSL allows.
								</span>
							</div>
							<ItemsWidget {id} {data} {disabled} kernel />
						</div>
						<DispatchSettings {id} {items} {disabled} />
					</div>
				{:else}
					<SocketsEditor {id} {sockets} {disabled} />
				{/if}
			</Popover.Content>
		</Popover.Root>
	</div>
	<textarea
		class="nodrag nowheel nokey bg-muted/50 focus:bg-muted min-h-24 w-full resize-y rounded-sm p-2 font-mono text-[11px] leading-snug [tab-size:2] outline-none"
		spellcheck="false"
		autocomplete="off"
		aria-label={PARTS[part].aria}
		readonly={disabled}
		value={text}
		oninput={handleInput}
		onkeydown={handleKeydown}
		onblur={commit}></textarea>
	{#if compute}
		<span class="text-muted-foreground text-xs">
			Also given: gid, lid, wid, lindex, texel, size.
		</span>
	{/if}
</div>
