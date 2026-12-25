<script lang="ts">
	import { Button, Dialog, Input } from "$theme";
	import { untrack } from "svelte";

	import { getGraphManager } from "../graph-manager.svelte";
	import { DEFAULT_LIVE_PORT, getLiveBridge } from "../live-bridge.svelte";

	const graph = getGraphManager();
	const bridge = getLiveBridge();

	let port = $state(DEFAULT_LIVE_PORT);
	let code = $state("");

	// Every edit, the user's or the agent's own, is reported to the bridge, which
	// sends `changed` only for what the agent hasn't seen.
	$effect(() => {
		// The documents read so far are tracked by their fields, which moves include. A document copied in
		// later is not in the map yet: the content revision moves with its edits, but not with a node's move.
		const tracked: unknown[] = [...graph.project.definitions.values()].map((doc) => [
			doc.nodes,
			doc.edges,
			doc.label,
			doc.locked,
			doc.typeVariables,
			doc.inputs,
			doc.outputs,
			doc.defaults,
		]);
		tracked.push(graph.contentRevision, graph.settings, graph.assets);
		untrack(() => {
			bridge.edited();
		});
	});

	// Leaving the page says goodbye, so the server doesn't wait for the socket to drop.
	$effect(() => {
		const leaving = () => {
			bridge.disconnect();
		};
		window.addEventListener("pagehide", leaving);
		return () => {
			window.removeEventListener("pagehide", leaving);
		};
	});

	function submit(event: SubmitEvent) {
		event.preventDefault();
		bridge.pair(port, code.trim());
	}

	function formatTime(at: number): string {
		return new Date(at).toLocaleTimeString();
	}
</script>

<Dialog.Root bind:open={bridge.dialogOpen}>
	<Dialog.Content class="sm:max-w-md">
		<Dialog.Header>
			<Dialog.Title>Connect an agent</Dialog.Title>
			<Dialog.Description>
				An AI agent working through webgpu-nodes-mcp on this computer can edit this project.
				Its edits appear here and go into your undo history.
			</Dialog.Description>
		</Dialog.Header>

		<form class="flex flex-col gap-4" onsubmit={submit}>
			<div class="grid grid-cols-2 gap-3">
				<label class="flex flex-col gap-1.5 text-sm">
					<span class="font-medium">Port</span>
					<Input
						type="number"
						min={1}
						max={65535}
						bind:value={port}
						disabled={bridge.status.kind !== "idle"}
					/>
				</label>
				<label class="flex flex-col gap-1.5 text-sm">
					<span class="font-medium">Pairing code</span>
					<Input
						autocomplete="off"
						placeholder="K7QM2XP4"
						bind:value={code}
						disabled={bridge.status.kind !== "idle"}
					/>
				</label>
			</div>

			<p class="text-muted-foreground text-xs">
				The agent's live_status tool shows the code; the server prints it when it starts.
				Chrome may ask whether this page can reach devices on your local network (Local
				Network Access). Allow it, or the connection is refused.
			</p>

			<div class="flex flex-col gap-1 text-sm" role="status">
				{#if bridge.status.kind === "idle"}
					<span>Not connected.</span>
				{:else if bridge.status.kind === "connecting"}
					<span>Connecting to {bridge.status.url}…</span>
				{:else}
					<span>
						Connected to {bridge.status.url} as “{bridge.status.projectName}”.
					</span>
					<span class="text-muted-foreground text-xs">
						{#if bridge.lastRequest}
							Last request: {bridge.lastRequest.method} at {formatTime(
								bridge.lastRequest.at,
							)}.
						{:else}
							No requests yet.
						{/if}
					</span>
				{/if}
				{#if bridge.problem}
					<span class="text-destructive text-xs">{bridge.problem}</span>
				{/if}
			</div>

			<Dialog.Footer>
				{#if bridge.status.kind === "idle"}
					<Button type="submit" disabled={code.trim() === ""}>Connect</Button>
				{:else}
					<Button
						type="button"
						variant="outline"
						onclick={() => {
							bridge.disconnect();
						}}
					>
						Disconnect
					</Button>
				{/if}
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
