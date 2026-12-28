<script lang="ts">
	import { DropdownMenu as DropdownMenuPrimitive } from "bits-ui";

	import { cn } from "../../../utils.js";
	import { menuContentClass } from "./menu.js";
	import { contentMounted } from "./mount-on-open.svelte.js";

	let {
		ref = $bindable(null),
		sideOffset = 4,
		align = "start",
		class: className,
		...restProps
	}: DropdownMenuPrimitive.ContentProps = $props();
</script>

{#if contentMounted()}
	<DropdownMenuPrimitive.Portal>
		<DropdownMenuPrimitive.Content
			bind:ref
			{sideOffset}
			{align}
			class={cn(menuContentClass, className)}
			{...restProps}
		/>
	</DropdownMenuPrimitive.Portal>
{/if}
