<script lang="ts">
	import { DropdownMenu as DropdownMenuPrimitive } from "bits-ui";

	import { provideMountOnOpen } from "./mount-on-open.svelte.js";

	let { open = $bindable(false), ...restProps }: DropdownMenuPrimitive.RootProps = $props();

	provideMountOnOpen(() => open);
</script>

<DropdownMenuPrimitive.Root bind:open {...restProps} />
