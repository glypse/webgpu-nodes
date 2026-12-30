<script lang="ts">
	import { dev } from "$app/env";
	import {
		BUNDLE_EXTENSIONS,
		type ExportOptions,
		type LayoutCommand,
		preloadEditorModules,
	} from "$core";
	import {
		componentZip,
		DevTools,
		Editor,
		encodeVideo,
		exportFrame,
		GraphManager,
		LiveBridge,
		LiveBridgeStatus,
		MEDIA_ACCEPT,
		pickFiles,
		Preferences,
		Preview,
		recordingNotes,
		renderFrame,
		setDevTools,
		setGraphManager,
		setLiveBridge,
		setPreferences,
		setPreview,
		toggleMode,
		webHost,
	} from "$editor";
	import { AlertDialog, buttonVariants, Menubar } from "$theme";
	import { onMount } from "svelte";

	const graph = new GraphManager();
	setGraphManager(graph);

	// The editor is drawn under the loading shell: removing it shows the editor.
	onMount(() => {
		document.getElementById("loading-shell")?.remove();
		// The layout engine and the code printer load apart from the core, once the browser is idle.
		preloadEditorModules();
		// The library groups' types, which the first link menu would otherwise work out.
		graph.warmLibraryTypes();
	});

	const devTools = new DevTools(dev);
	setDevTools(devTools);

	const preferences = new Preferences();
	setPreferences(preferences);

	const preview = new Preview();
	// Before a canvas asks for a renderer: a choice made later makes a second one.
	preview.setBackendChoice(preferences.renderer);
	setPreview(preview);
	preview.play();
	$effect(() => () => {
		preview.destroy();
	});

	// The UI tests drive the preview and the project from the page where there are no controls yet.
	onMount(() => {
		if (!new URLSearchParams(location.search).has("test-handles")) return;
		Object.assign(globalThis, {
			wgn: {
				graph,
				preview,
				encodeVideo,
				recordingNotes,
				renderFrame,
				componentZip: (options: ExportOptions) =>
					componentZip(graph, options, (id) => graph.assetFiles.get(id), preview),
			},
		});
	});

	const live = new LiveBridge({
		graph,
		transport: webHost.agent,
		render: (time, size, live) =>
			renderFrame(preview, time, size, graph.settings.timing.fps, live),
	});
	setLiveBridge(live);
	$effect(() => () => {
		live.disconnect();
	});

	/** The project file picked over unsaved changes, until the user says to replace the open one. */
	let pendingUpload = $state<File | null>(null);

	async function handleUpload() {
		const [file] = await pickFiles({ accept: BUNDLE_EXTENSIONS.project });
		if (!file) return;
		if (graph.hasUnsavedChanges()) pendingUpload = file;
		else await graph.upload(file);
	}

	async function confirmUpload() {
		const file = pendingUpload;
		pendingUpload = null;
		if (file) await graph.upload(file);
	}

	async function handleImportMedia() {
		const files = await pickFiles({ accept: MEDIA_ACCEPT, multiple: true });
		await graph.importFiles(files);
	}

	function handleExportGroup() {
		const ref = graph.selectedGroupRef;
		if (!ref) return;
		graph.exportGroup(ref).catch((error: unknown) => {
			console.error("[graph] group export failed", error);
		});
	}

	/** The id of the first selected, enterable group node, if any. */
	function getSelectedGroupNodeId(): string | undefined {
		for (const id of graph.selectedNodeIds) {
			const node = graph.activeDocument.nodes.find((n) => n.id === id);
			if (node?.type === "node-group" && node.group) return id;
		}
		return undefined;
	}

	function handleGroupSelected() {
		const ids = graph.selectedNodeIds;
		if (ids.length === 0) return;
		graph.apply({ kind: "groupSelection", args: { selected: ids } });
	}

	function handleUngroupSelected() {
		const ids = graph.selectedNodeIds;
		if (ids.length === 0) return;
		graph.apply({ kind: "ungroupSelection", args: { selected: ids } });
	}

	function handlePreviewSelected() {
		const [id] = graph.selectedNodeIds;
		if (id) graph.apply({ kind: "previewNode", args: { nodeId: id } });
	}

	/** Why the last layout failed, shown until dismissed. */
	let layoutError = $state<string | null>(null);

	/** Runs a layout, which loads the layout engine the first time, and shows what goes wrong. */
	async function lay(command: LayoutCommand, then?: () => Promise<void> | undefined) {
		try {
			if (await graph.layout(command)) await then?.();
		} catch (error) {
			layoutError = error instanceof Error ? error.message : String(error);
		}
	}

	async function handleLayoutSelected() {
		await lay({ kind: "layoutSelection", args: null });
	}

	async function handleLayoutDocument() {
		// The document open now: the view is moved only if it is still the one open when the layout is done.
		const definitionRef = graph.activeDefinitionRef;
		await lay({ kind: "layoutDocument", args: { definitionRef } }, () =>
			graph.activeDefinitionRef === definitionRef ? graph.canvas?.fitView() : undefined,
		);
	}

	async function handleLayoutGraph() {
		await lay({ kind: "layoutProject", args: null }, () => graph.canvas?.fitView());
	}

	let pruneDialogOpen = $state(false);

	function openPruneDialog() {
		pruneDialogOpen = true;
	}

	function confirmPruneUnused() {
		graph.apply({ kind: "pruneUnusedDefinitions" });
		pruneDialogOpen = false;
	}

	function handleEnterGroup() {
		const id = getSelectedGroupNodeId();
		if (id) graph.apply({ kind: "enterGroup", args: { groupNodeId: id } });
	}

	function handleExitGroup() {
		graph.apply({ kind: "exitGroup" });
	}

	/** The selected node's sheet, or that of the group entered. */
	function handleToggleNodeSheet() {
		const id = graph.selectedNodeIds[0] ?? graph.path.at(-1);
		if (id) graph.openSheet(id);
		else graph.sheetNodeId = null;
	}

	const hasSelection = $derived(graph.selectedNodeIds.length > 0);
	const hasSelectedGroup = $derived(getSelectedGroupNodeId() !== undefined);
	const canExitGroup = $derived(graph.path.length > 0);
	const prunableGroups = $derived(graph.getPrunableGroups());
	const hasPrunable = $derived(prunableGroups.length > 0);

	async function handleImportGroups() {
		const files = await pickFiles({ accept: BUNDLE_EXTENSIONS.groups, multiple: true });
		if (files.length === 0) return;
		await graph.importGroupFiles(files);
	}

	function handleBeforeUnload(event: BeforeUnloadEvent) {
		if (graph.hasUnsavedChanges()) event.preventDefault();
	}

	function handleKeydown(event: KeyboardEvent) {
		if (event.key === "m" && (event.metaKey || event.ctrlKey)) {
			event.preventDefault();
			toggleMode();
		}
	}
</script>

<svelte:window onkeydown={handleKeydown} onbeforeunload={handleBeforeUnload} />

<div class="flex h-dvh w-full flex-col overflow-hidden">
	<Menubar.Root class="flex items-center gap-1 border-b p-2">
		<Menubar.Menu>
			<Menubar.Trigger>File</Menubar.Trigger>
			<Menubar.Content>
				<Menubar.Item
					onSelect={() => {
						graph.save().catch((error: unknown) => {
							console.error("[graph] save failed", error);
						});
					}}
				>
					Save
				</Menubar.Item>
				<Menubar.Item onSelect={handleUpload}>Upload</Menubar.Item>
				<Menubar.Item onSelect={handleImportMedia}>Import media…</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item onSelect={handleExportGroup} disabled={!graph.selectedGroupRef}>
					Export selected group
				</Menubar.Item>
				<Menubar.Item onSelect={handleImportGroups}>Import groups</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item
					onSelect={() => {
						live.dialogOpen = true;
					}}
				>
					Connect an agent…
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item
					onSelect={() => {
						exportFrame(preview).catch((error: unknown) => {
							console.error("[export] frame export failed", error);
						});
					}}
				>
					Export frame as PNG
				</Menubar.Item>
				<Menubar.Item
					onSelect={() => {
						preview.exportDialogOpen = true;
					}}
				>
					Export video…
				</Menubar.Item>
				<Menubar.Item
					onSelect={() => {
						preview.componentDialogOpen = true;
					}}
				>
					Export as component…
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item
					onSelect={() => {
						graph.settingsPage = "canvas";
					}}
				>
					Project settings…
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.CheckboxItem bind:checked={devTools.enabled}>
					Developer tools
				</Menubar.CheckboxItem>
			</Menubar.Content>
		</Menubar.Menu>

		<Menubar.Menu>
			<Menubar.Trigger>Edit</Menubar.Trigger>
			<Menubar.Content>
				<Menubar.Item
					onSelect={() => graph.apply({ kind: "undo" })}
					disabled={!graph.history.canUndo}
				>
					Undo
					<Menubar.Shortcut>⌘Z</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Item
					onSelect={() => graph.apply({ kind: "redo" })}
					disabled={!graph.history.canRedo}
				>
					Redo
					<Menubar.Shortcut>⇧⌘Z</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item
					onSelect={handleGroupSelected}
					disabled={!(hasSelection && !graph.isLocked)}
				>
					Group selected
					<Menubar.Shortcut>⌘G</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Item
					onSelect={handleUngroupSelected}
					disabled={!(hasSelectedGroup && !graph.isLocked)}
				>
					Ungroup selected
					<Menubar.Shortcut>⌥⌘G</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Item
					onSelect={() =>
						graph.apply({
							kind: "frameNodes",
							args: { nodeIds: graph.selectedNodeIds },
						})}
					disabled={!(hasSelection && !graph.isLocked)}
				>
					Frame selected
					<Menubar.Shortcut>F</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item
					onSelect={handlePreviewSelected}
					disabled={!(graph.selectedNodeIds.length === 1 && !graph.isLocked)}
				>
					Preview selected node
					<Menubar.Shortcut>⇧⌘Click</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item
					onSelect={handleLayoutSelected}
					disabled={!(hasSelection && !graph.isLocked)}
				>
					Layout selected nodes
				</Menubar.Item>
				<Menubar.Item onSelect={handleLayoutGraph}>Layout graph</Menubar.Item>
				<Menubar.Item onSelect={handleLayoutDocument} disabled={graph.isLocked}>
					Layout document
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item onSelect={openPruneDialog} disabled={!hasPrunable}>
					Remove all unused group references
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item onSelect={handleEnterGroup} disabled={!hasSelectedGroup}>
					Enter node group
					<Menubar.Shortcut>↵</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Item onSelect={handleExitGroup} disabled={!canExitGroup}>
					Exit node group
					<Menubar.Shortcut>Esc</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item
					onSelect={handleToggleNodeSheet}
					disabled={!(hasSelection || canExitGroup || graph.sheetNodeId)}
				>
					Toggle node sheet
					<Menubar.Shortcut>N</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item
					onSelect={() => {
						graph.settingsPage = "appearance";
					}}
				>
					Preferences…
				</Menubar.Item>
			</Menubar.Content>
		</Menubar.Menu>

		<Menubar.Menu>
			<Menubar.Trigger>Display</Menubar.Trigger>
			<Menubar.Content>
				<Menubar.Item
					onSelect={() => {
						toggleMode();
					}}
				>
					Toggle mode <Menubar.Shortcut>⌘M</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item onSelect={() => preview.toggle()}>
					{preview.playing ? "Pause" : "Play"}
					<Menubar.Shortcut>Space</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Separator />
				<Menubar.Item disabled={!preview.view} onSelect={() => preview.view?.zoomIn()}>
					Zoom preview in <Menubar.Shortcut>+</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Item disabled={!preview.view} onSelect={() => preview.view?.zoomOut()}>
					Zoom preview out <Menubar.Shortcut>−</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Item disabled={!preview.view} onSelect={() => preview.view?.fit()}>
					Fit preview <Menubar.Shortcut>0</Menubar.Shortcut>
				</Menubar.Item>
				<Menubar.Item disabled={!preview.view} onSelect={() => preview.view?.actualSize()}>
					Preview at actual size <Menubar.Shortcut>1</Menubar.Shortcut>
				</Menubar.Item>
			</Menubar.Content>
		</Menubar.Menu>

		<LiveBridgeStatus class="ml-auto" />
	</Menubar.Root>

	<AlertDialog.Root
		bind:open={
			() => graph.fileProblems.length > 0,
			(open) => {
				if (!open) graph.fileProblems = [];
			}
		}
	>
		<AlertDialog.Content interactOutsideBehavior="ignore" showCloseButton={false}>
			<AlertDialog.Header>
				<AlertDialog.Title>Some files couldn't be used</AlertDialog.Title>
				<AlertDialog.Description>
					What couldn't be read was left out.
				</AlertDialog.Description>
			</AlertDialog.Header>
			<ul class="flex max-h-60 flex-col gap-1 overflow-auto text-sm">
				{#each graph.fileProblems as problem, i (i)}
					<li class="wrap-anywhere">{problem}</li>
				{/each}
			</ul>
			<AlertDialog.Footer>
				<AlertDialog.Action
					class={buttonVariants()}
					onclick={() => {
						graph.fileProblems = [];
					}}
				>
					OK
				</AlertDialog.Action>
			</AlertDialog.Footer>
		</AlertDialog.Content>
	</AlertDialog.Root>

	<AlertDialog.Root
		bind:open={
			() => layoutError !== null,
			(open) => {
				if (!open) layoutError = null;
			}
		}
	>
		<AlertDialog.Content interactOutsideBehavior="ignore" showCloseButton={false}>
			<AlertDialog.Header>
				<AlertDialog.Title>The layout couldn't be made</AlertDialog.Title>
				<AlertDialog.Description class="wrap-anywhere"
					>{layoutError}</AlertDialog.Description
				>
			</AlertDialog.Header>
			<AlertDialog.Footer>
				<AlertDialog.Action
					class={buttonVariants()}
					onclick={() => {
						layoutError = null;
					}}
				>
					OK
				</AlertDialog.Action>
			</AlertDialog.Footer>
		</AlertDialog.Content>
	</AlertDialog.Root>
	<AlertDialog.Root
		bind:open={
			() => pendingUpload !== null,
			(open) => {
				if (!open) pendingUpload = null;
			}
		}
	>
		<AlertDialog.Content interactOutsideBehavior="ignore" showCloseButton={false}>
			<AlertDialog.Header>
				<AlertDialog.Title>Replace the open project?</AlertDialog.Title>
				<AlertDialog.Description>
					Changes made since the project was last saved will be lost.
				</AlertDialog.Description>
			</AlertDialog.Header>
			<AlertDialog.Footer>
				<AlertDialog.Cancel class={buttonVariants({ variant: "outline" })}>
					Cancel
				</AlertDialog.Cancel>
				<AlertDialog.Action class={buttonVariants()} onclick={confirmUpload}>
					Replace
				</AlertDialog.Action>
			</AlertDialog.Footer>
		</AlertDialog.Content>
	</AlertDialog.Root>
	<AlertDialog.Root bind:open={pruneDialogOpen}>
		<AlertDialog.Content interactOutsideBehavior="ignore" showCloseButton={false}>
			<AlertDialog.Header>
				<AlertDialog.Title>Remove unused group references?</AlertDialog.Title>
				<AlertDialog.Description>
					This will permanently delete the following group definition{prunableGroups.length ===
					1
						? ""
						: "s"} that {prunableGroups.length === 1 ? "is" : "are"} not referenced by any
					node in the project.
				</AlertDialog.Description>
			</AlertDialog.Header>
			<ul class="flex max-h-64 flex-col gap-1 overflow-y-auto text-sm">
				{#each prunableGroups as group (group.ref)}
					<li class="flex items-center justify-between gap-4 rounded-md border px-3 py-2">
						<span class="font-medium">{group.label}</span>
						<span class="text-muted-foreground tabular-nums">
							{group.nodeCount}
							{group.nodeCount === 1 ? "node" : "nodes"}
						</span>
					</li>
				{/each}
			</ul>
			<AlertDialog.Footer>
				<AlertDialog.Cancel class={buttonVariants({ variant: "outline" })}>
					Cancel
				</AlertDialog.Cancel>
				<AlertDialog.Action class={buttonVariants()} onclick={confirmPruneUnused}>
					Remove {prunableGroups.length}
				</AlertDialog.Action>
			</AlertDialog.Footer>
		</AlertDialog.Content>
	</AlertDialog.Root>

	<Editor class="min-h-0 flex-1" />
</div>
