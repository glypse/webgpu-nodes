<script lang="ts">
	import { ToggleGroup } from "$theme";

	import { getPreferences, type RendererChoice } from "../../preferences.svelte";
	import SettingField from "./SettingField.svelte";

	const preferences = getPreferences();

	const RENDERERS: { value: RendererChoice; label: string }[] = [
		{ value: "auto", label: "Auto" },
		{ value: "webgpu", label: "WebGPU" },
		{ value: "webgl2", label: "WebGL 2" },
	];
</script>

<SettingField
	label="Renderer"
	description="Auto draws with WebGPU where the browser has it, else WebGL 2. WebGL 2 can't run some features; the preview says which."
>
	<ToggleGroup.Root
		type="single"
		value={preferences.renderer}
		onValueChange={(value: string) => {
			const renderer = RENDERERS.find((r) => r.value === value);
			if (renderer) preferences.renderer = renderer.value;
		}}
	>
		{#each RENDERERS as renderer (renderer.value)}
			<ToggleGroup.Item value={renderer.value} class="px-3">
				{renderer.label}
			</ToggleGroup.Item>
		{/each}
	</ToggleGroup.Root>
</SettingField>
