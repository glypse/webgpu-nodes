<script lang="ts">
	import { Button } from "$theme";

	import { getLiveBridge } from "../live-bridge.svelte";

	let { class: className }: { class?: string } = $props();

	const bridge = getLiveBridge();
</script>

{#if bridge.attached}
	<div class={["text-muted-foreground flex items-center gap-2 text-xs", className]} role="status">
		<span class="bg-primary size-2 rounded-full" aria-hidden="true"></span>
		<span>An agent is connected</span>
		<Button
			size="xs"
			variant="outline"
			onclick={() => {
				bridge.disconnect();
			}}
		>
			Disconnect
		</Button>
	</div>
{/if}
