<script lang="ts">
	import { Select as SelectPrimitive } from "bits-ui";

	import { provideMountOnOpen } from "../menu/mount-on-open.svelte.js";

	let { open = $bindable(false), ...restProps }: SelectPrimitive.RootProps = $props();

	provideMountOnOpen(() => open);
</script>

<SelectPrimitive.Root bind:open {...restProps} />
