<script lang="ts">
	import {
		DOMAIN_OF_SIZE,
		DOMAIN_SETTING,
		TEXELS_SETTING,
		WORKGROUP_SETTING,
		type ZoneItem,
	} from "$core";
	import { Select } from "$theme";

	import { getGraphManager } from "../graph-manager.svelte";

	const graph = getGraphManager();

	/** The node whose dispatch this sets. */
	let { id, items, disabled }: { id: string; items: ZoneItem[]; disabled: boolean } = $props();

	const node = $derived(graph.resolveNode(id));
	/** The dispatch's settings as the core describes them, with their options. */
	const dispatchSettings = $derived(node ? graph.resolveDescriptor(node).settings : []);
	/** The items kept in textures: a buffer has no texels to cover. */
	const textures = $derived(items.filter((i) => !i.buffer));
	/** What the dispatch covers: the domain setting's item or size, else the first texture item. */
	const domain = $derived.by(() => {
		const set = node?.data.settings?.[DOMAIN_SETTING];
		const item = textures.find((i) => i.id === set);
		if (item) return item.id;
		return set === DOMAIN_OF_SIZE ? set : (textures[0]?.id ?? DOMAIN_OF_SIZE);
	});
	type Setting = ReturnType<typeof graph.resolveDescriptor>["settings"][number];
	const value = (setting: Setting) =>
		node?.data.settings?.[setting.key] ?? setting.options[0]?.value;
	/** Texels left unset are the workgroup's size, as the core reads them. */
	const texels = $derived.by(() => {
		const set = node?.data.settings ?? {};
		const workgroup = dispatchSettings.find((s) => s.key === WORKGROUP_SETTING);
		return set[TEXELS_SETTING] ?? set[WORKGROUP_SETTING] ?? workgroup?.options[0]?.value;
	});
	/** Why the core refused the last dispatch setting picked, until one is accepted. */
	let refusal = $state<string | undefined>(undefined);

	const DISPATCH_DESCRIPTIONS: Record<string, string> = {
		[WORKGROUP_SETTING]:
			"Invocations in each workgroup, as a width by height. Each workgroup covers the texels below.",
		[TEXELS_SETTING]:
			"Texels each workgroup covers, at most its workgroup size. Only the invocations on those texels write.",
	};

	/** Sets a dispatch setting through the model, showing the core's reason when it refuses. */
	function pickDispatch(key: string, value: string) {
		refusal = graph.tryApply({ kind: "setSetting", args: { nodeId: id, key, value } });
	}
</script>

{#if node}
	<div class="flex flex-col gap-4">
		{#each dispatchSettings as setting (setting.key)}
			{@const current = setting.key === TEXELS_SETTING ? texels : value(setting)}
			<div class="flex flex-col gap-1.5">
				<span class="text-sm font-medium">{setting.label}</span>
				<Select.Root
					type="single"
					name="{id}-{setting.key}"
					value={current}
					{disabled}
					onValueChange={(value: string) => pickDispatch(setting.key, value)}
				>
					<Select.Trigger class="w-full" title={setting.label}>
						{setting.options.find((o) => o.value === current)?.label ?? current}
					</Select.Trigger>
					<Select.Content>
						{#each setting.options as option (option.value)}
							<Select.Item value={option.value} label={option.label}>
								{option.label}
							</Select.Item>
						{/each}
					</Select.Content>
				</Select.Root>
				<span class="text-muted-foreground text-xs">
					{DISPATCH_DESCRIPTIONS[setting.key] ?? ""}
				</span>
			</div>
		{/each}
		<div class="flex flex-col gap-1.5">
			<span class="text-sm font-medium">Domain</span>
			<Select.Root
				type="single"
				name="{id}-domain"
				value={domain}
				{disabled}
				onValueChange={(value: string) => pickDispatch(DOMAIN_SETTING, value)}
			>
				<Select.Trigger class="w-full" title="Domain">
					{textures.find((i) => i.id === domain)?.label ?? "Size"}
				</Select.Trigger>
				<Select.Content>
					{#each textures as item (item.id)}
						<Select.Item value={item.id} label={item.label}>{item.label}</Select.Item>
					{/each}
					<Select.Item value={DOMAIN_OF_SIZE} label="Size">Size</Select.Item>
				</Select.Content>
			</Select.Root>
			<span class="text-muted-foreground text-xs">
				The texels invocations compute: those of an item, or of the Compute Output's domain
				size input.
			</span>
		</div>
		{#if refusal}
			<span class="text-destructive text-xs" role="alert">{refusal}</span>
		{/if}
	</div>
{/if}
