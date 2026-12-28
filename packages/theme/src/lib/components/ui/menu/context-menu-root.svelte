<script lang="ts">
	import { ContextMenu as ContextMenuPrimitive } from "bits-ui";

	import { provideMountOnOpen } from "./mount-on-open.svelte.js";

	let { open = $bindable(false), ...restProps }: ContextMenuPrimitive.RootProps = $props();

	provideMountOnOpen(() => open);
</script>

<ContextMenuPrimitive.Root bind:open {...restProps} />
