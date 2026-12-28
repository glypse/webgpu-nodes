<script lang="ts">
	import { ContextMenu as ContextMenuPrimitive } from "bits-ui";

	import { cn } from "../../../utils.js";
	import { menuContentClass } from "./menu.js";
	import { contentMounted } from "./mount-on-open.svelte.js";

	let {
		ref = $bindable(null),
		class: className,
		...restProps
	}: ContextMenuPrimitive.ContentProps = $props();
</script>

{#if contentMounted()}
	<ContextMenuPrimitive.Portal>
		<ContextMenuPrimitive.Content
			bind:ref
			class={cn(menuContentClass, className)}
			{...restProps}
		/>
	</ContextMenuPrimitive.Portal>
{/if}
