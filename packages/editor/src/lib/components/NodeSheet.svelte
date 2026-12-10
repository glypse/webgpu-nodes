<script lang="ts">
	import { isZoneNodeType, LAYOUT_FRAME } from "$core";
	import { Button, Checkbox, Dialog, Input } from "$theme";
	import ArrowCounterClockwiseIcon from "phosphor-svelte/lib/ArrowCounterClockwiseIcon";

	import { getGraphManager } from "../graph-manager.svelte";
	import FrameSettings from "./FrameSettings.svelte";
	import InterfaceSettings from "./InterfaceSettings.svelte";
	import ZoneSettings from "./ZoneSettings.svelte";

	const graph = getGraphManager();

	const node = $derived(graph.sheetNodeId ? graph.resolveNode(graph.sheetNodeId) : undefined);

	/** Whether the node is in the document in view (or is the group entered there). */
	const inView = $derived(node !== undefined && graph.activeDocument.nodesById.has(node.id));
	const locked = $derived.by(() => {
		if (inView) return graph.isLocked;
		const path = graph.path;
		return path.at(-1) === node?.id ? graph.isLockedAt(path.slice(0, -1)) : true;
	});

	const boundary = $derived(node?.type === "group-input" || node?.type === "group-output");

	/** The group node whose group is set up here: the node, or the group its boundary is in. */
	const groupId = $derived.by(() => {
		if (node?.type === "node-group") return node.id;
		return inView && boundary ? graph.path.at(-1) : undefined;
	});
	/**
	 * The definition whose interface is set up here: a group's, or the root's
	 * when a boundary is at the root (its inputs are the project's).
	 */
	const interfaceRef = $derived.by(() => {
		if (node?.type === "node-group") return node.group?.definitionRef;
		return inView && boundary ? graph.activeDefinitionRef : undefined;
	});
	const interfaceLocked = $derived(
		groupId ? (graph.resolveNode(groupId)?.group?.locked ?? true) : locked,
	);
	const zoneId = $derived(
		inView && node && isZoneNodeType(node.type)
			? graph.activeZones.zoneOfBoundary.get(node.id)
			: undefined,
	);

	const defaultLabel = $derived(node ? graph.defaultNodeLabel(node.id) : "");
	let labelBuffer = $derived(node?.data.label ?? "");

	function commitLabel() {
		if (node)
			graph.apply({ kind: "setNodeLabel", args: { nodeId: node.id, label: labelBuffer } });
		labelBuffer = node?.data.label ?? "";
	}
</script>

<Dialog.Root
	open={node !== undefined}
	onOpenChange={(open: boolean) => {
		if (open) return;
		// Closing can skip the field's blur.
		commitLabel();
		graph.sheetNodeId = null;
	}}
>
	<Dialog.Content
		side="right"
		class="w-[350px] overflow-y-auto sm:w-[400px]"
		onOpenAutoFocus={(e: Event) => e.preventDefault()}
		escapeKeydownBehavior="ignore"
	>
		{#if node}
			<Dialog.Header class="gap-0.5 p-4">
				<Dialog.Title>{node.data.label ?? defaultLabel}</Dialog.Title>
				{#if node.data.label !== undefined}
					<Dialog.Description>{defaultLabel}</Dialog.Description>
				{/if}
			</Dialog.Header>
			<div class="flex flex-col gap-4 p-4">
				<div class="flex flex-col gap-1.5">
					<span class="text-sm font-medium">Label</span>
					<div class="flex items-center gap-1">
						<Input
							bind:value={labelBuffer}
							placeholder={defaultLabel}
							disabled={locked}
							onblur={commitLabel}
							onkeydown={(e: KeyboardEvent) => {
								if (e.key === "Enter") {
									e.preventDefault();
									(e.currentTarget as HTMLInputElement).blur();
								}
							}}
						/>
						<Button
							variant="ghost"
							size="icon-sm"
							title="Reset to {defaultLabel}"
							disabled={locked || node.data.label === undefined}
							onclick={() =>
								graph.apply({
									kind: "setNodeLabel",
									args: { nodeId: node.id, label: undefined },
								})}
						>
							<ArrowCounterClockwiseIcon />
						</Button>
					</div>
				</div>
				{#if node.type === "reroute"}
					<label class="flex items-start gap-2">
						<Checkbox
							class="mt-0.5"
							checked={node.data.hideLinks === true}
							disabled={locked}
							onCheckedChange={(checked: boolean) =>
								graph.apply({
									kind: "updateNodeData",
									args: {
										nodeId: node.id,
										patch: { hideLinks: checked || undefined },
										options: { retype: false },
									},
								})}
						/>
						<span class="flex flex-col gap-0.5">
							<span class="text-sm font-medium">Hide links</span>
							<span class="text-muted-foreground text-xs">
								Its links are drawn as tags named after it on the inputs they reach.
								Link it to an input from anywhere by dragging from the input and
								picking it in the add menu (Layout › Named reroutes).
							</span>
						</span>
					</label>
				{/if}
				{#if node.type === LAYOUT_FRAME}
					<FrameSettings frameId={node.id} {locked} />
				{/if}
				{#if interfaceRef}
					<InterfaceSettings
						definitionRef={interfaceRef}
						{groupId}
						locked={interfaceLocked}
					/>
				{/if}
				{#if zoneId}
					<ZoneSettings {zoneId} />
				{/if}
			</div>
		{/if}
	</Dialog.Content>
</Dialog.Root>
