<script lang="ts">
	// The code pane's entry point, loaded with the area that shows it. Everything the
	// pane needs (CodeMirror, the TypeScript checker's types, the lib files) is in the
	// module it imports, so it's fetched only when a code pane opens.
	import AreaHeader from "../components/AreaHeader.svelte";

	let { areaId }: { areaId: string } = $props();

	const pane = import("./CodePane.svelte");
</script>

{#await pane}
	<div class="flex h-full min-h-0 flex-col">
		<AreaHeader {areaId} />
	</div>
{:then module}
	{@const Pane = module.default}
	<Pane {areaId} />
{:catch}
	<div class="flex h-full min-h-0 flex-col">
		<AreaHeader {areaId} />
		<p class="text-destructive p-3 text-sm">The code pane couldn't load.</p>
	</div>
{/await}
