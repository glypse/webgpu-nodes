<script lang="ts">
	import { type NodeData } from "$core";
	import { type CameraDevice, listCameras } from "$runtime";
	import { Select } from "$theme";
	import { untrack } from "svelte";

	import { getGraphManager } from "../../graph-manager.svelte";

	let { id, data, disabled }: { id: string; data: NodeData; disabled: boolean } = $props();

	const graph = getGraphManager();
	const DEFAULT = "\0default";

	/** The browser's camera ids are its own, for one site: the project keeps the choice anyway. */
	const device = $derived(data.settings?.device ?? "");

	let cameras = $state<CameraDevice[]>([]);

	async function refresh() {
		cameras = await listCameras().catch(() => []);
	}

	// The browser names its cameras once the page has permission, which a Webcam in the project
	// asks for: the list is read when the menu opens and when the cameras change.
	$effect(() => {
		untrack(() => void refresh());
		const devices = (navigator as Partial<Navigator>).mediaDevices;
		const changed = () => void refresh();
		devices?.addEventListener("devicechange", changed);
		return () => {
			devices?.removeEventListener("devicechange", changed);
		};
	});

	const chosen = $derived(cameras.find((camera) => camera.id === device));

	function pick(value: string) {
		graph.apply({
			kind: "setSetting",
			args: { nodeId: id, key: "device", value: value === DEFAULT ? "" : value },
		});
	}
</script>

<div class="nodrag flex flex-col gap-1 px-2 py-1">
	<Select.Root
		type="single"
		name="{id}-device"
		value={device === "" ? DEFAULT : device}
		{disabled}
		onValueChange={pick}
		onOpenChange={(open: boolean) => {
			if (open) void refresh();
		}}
	>
		<Select.Trigger class="w-full" title="Camera">
			<span class="truncate">
				{device === "" ? "Default" : (chosen?.label ?? "Another machine's camera")}
			</span>
		</Select.Trigger>
		<Select.Content>
			<Select.Item value={DEFAULT} label="Default">Default</Select.Item>
			{#each cameras as camera (camera.id)}
				<Select.Item value={camera.id} label={camera.label}>{camera.label}</Select.Item>
			{/each}
		</Select.Content>
	</Select.Root>
</div>
