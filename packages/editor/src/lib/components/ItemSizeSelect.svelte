<script lang="ts">
	import type { ZoneItem } from "$core";
	import { Select } from "$theme";

	let {
		name,
		size,
		disabled,
		title,
		class: className,
		onpick,
	}: {
		name: string;
		size: ZoneItem["size"];
		disabled: boolean;
		title: string;
		class?: string;
		onpick: (size: ZoneItem["size"]) => void;
	} = $props();

	const LABELS = { canvas: "Canvas", scale: "Scale", pixels: "Pixels" } as const;
	const value = $derived(size ?? "canvas");
</script>

<Select.Root
	type="single"
	{name}
	{value}
	{disabled}
	onValueChange={(next: string) =>
		onpick(next === "scale" || next === "pixels" ? next : undefined)}
>
	<Select.Trigger class={className} {title}>
		{LABELS[value]}
	</Select.Trigger>
	<Select.Content>
		<Select.Item value="canvas" label="Canvas">Canvas</Select.Item>
		<Select.Item value="scale" label="Scale">Scale</Select.Item>
		<Select.Item value="pixels" label="Pixels">Pixels</Select.Item>
	</Select.Content>
</Select.Root>
