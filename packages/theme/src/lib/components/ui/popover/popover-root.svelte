<script lang="ts">
	import { Popover as PopoverPrimitive } from "bits-ui";

	import { provideMountOnOpen } from "../menu/mount-on-open.svelte.js";

	let { open = $bindable(false), ...restProps }: PopoverPrimitive.RootProps = $props();

	provideMountOnOpen(() => open);
</script>

<PopoverPrimitive.Root bind:open {...restProps} />
