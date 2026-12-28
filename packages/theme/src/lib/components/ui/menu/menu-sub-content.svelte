<script lang="ts">
	import { DropdownMenu as MenuPrimitive } from "bits-ui";

	import { cn } from "../../../utils.js";
	import { menuContentClass } from "./menu.js";
	import { contentMounted } from "./mount-on-open.svelte.js";

	let {
		ref = $bindable(null),
		class: className,
		align = "start",
		alignOffset = -3,
		...restProps
	}: MenuPrimitive.SubContentProps = $props();
</script>

{#if contentMounted()}
	<MenuPrimitive.Portal>
		<MenuPrimitive.SubContent
			bind:ref
			{align}
			{alignOffset}
			class={cn(menuContentClass, className)}
			{...restProps}
		/>
	</MenuPrimitive.Portal>
{/if}
