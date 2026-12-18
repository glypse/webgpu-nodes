<script lang="ts">
	import {
		DEFAULT_MAX_ITERATIONS,
		DOMAIN_SETTING,
		hasTextureItems,
		isInferredItem,
		keepsTextures,
		MAX_PASS_ITERATIONS,
		SOCKET_TYPES,
		type SocketType,
		TEXELS_SETTING,
		TEXTURE_FORMATS,
		WGSL_TYPES,
		WORKGROUP_SETTING,
		type ZoneItem,
		zoneMaxIterations,
	} from "$core";
	import { Button, Checkbox, DropdownMenu, Input, Scrubbable, Select } from "$theme";
	import ArrowDownIcon from "phosphor-svelte/lib/ArrowDownIcon";
	import ArrowUpIcon from "phosphor-svelte/lib/ArrowUpIcon";
	import CheckIcon from "phosphor-svelte/lib/CheckIcon";
	import TrashIcon from "phosphor-svelte/lib/TrashIcon";
	import { SvelteMap } from "svelte/reactivity";

	import { getGraphManager } from "../graph-manager.svelte";
	import TypePicker from "./TypePicker.svelte";

	const graph = getGraphManager();

	/** The zone's input node. */
	let { zoneId }: { zoneId: string } = $props();

	const kind = $derived(graph.zoneKind(zoneId));
	/** Whether its items are kept in textures, so their types include texture. */
	const kept = $derived(keepsTextures(kind));
	/** Whether its items have a format and a size. */
	const sized = $derived(hasTextureItems(kind));
	const itemTypes = $derived(kept ? SOCKET_TYPES : WGSL_TYPES);
	/** The boundary node holding the item size inputs. */
	const sizeNode = $derived(
		kind === "passes"
			? "Repeat Passes Output"
			: kind === "compute"
				? "Compute Output"
				: "Simulation Input",
	);
	const items = $derived(graph.getZoneItems(zoneId));
	const inputNode = $derived(graph.resolveNode(zoneId));
	const maxIterations = $derived(
		inputNode ? zoneMaxIterations(inputNode) : DEFAULT_MAX_ITERATIONS,
	);
	const locked = $derived(graph.isLocked);
	/** The type variables of the group the zone is in, which its items may share. */
	const variables = $derived(graph.activeDocument.typeVariables);

	function variableOf(item: ZoneItem) {
		const type = item.type;
		return typeof type === "object" ? variables.find((v) => v.id === type.variable) : undefined;
	}

	/** The picker's value for the format an item's type decides. */
	const DEFAULT_FORMAT = "\0default";

	// Label text being edited, by item. Committed on blur, so typing doesn't
	// regenerate the shader on every keystroke; an entry is kept only until then.
	const labelBuffer = new SvelteMap<string, string>();

	function sizeKind(item: ZoneItem): "canvas" | "scale" | "pixels" {
		return item.size ?? "canvas";
	}

	function commitLabel(itemId: string) {
		const value = labelBuffer.get(itemId);
		labelBuffer.delete(itemId);
		if (value !== undefined)
			graph.apply({ kind: "renameZoneItem", args: { zoneId, itemId, label: value } });
	}

	/** The compute zone's output node, which holds its dispatch settings. */
	const outputId = $derived(
		kind === "compute" ? graph.activeZones.zones.get(zoneId)?.outputId : undefined,
	);
	const outputNode = $derived(outputId ? graph.resolveNode(outputId) : undefined);
	/** The dispatch's settings as the core describes them, with their options. */
	const dispatchSettings = $derived(
		outputNode ? graph.resolveDescriptor(outputNode).settings : [],
	);
	/** The item the dispatch covers: its domain setting's, else the first. */
	const domainItem = $derived(
		items.find((i) => i.id === outputNode?.data.settings?.[DOMAIN_SETTING]) ?? items[0],
	);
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
		if (!outputId) return;
		refusal = graph.tryApply({ kind: "setSetting", args: { nodeId: outputId, key, value } });
	}

	function handleEnterBlur(e: KeyboardEvent) {
		if (e.key === "Enter") {
			e.preventDefault();
			(e.target as HTMLInputElement).blur();
		}
	}
</script>

<div class="flex flex-col gap-4">
	{#if kind === "passes"}
		<div class="flex flex-col gap-1.5">
			<span class="text-sm font-medium">Repeat Passes zone</span>
			<span class="text-muted-foreground text-xs">
				Repeats the passes that read an item or the iteration, as many times as the count
				says, within a frame. Each item is kept in a texture between iterations, whose size
				can change with every one. The count is clamped to {MAX_PASS_ITERATIONS}. Passes
				that read neither run once, before the loop.
			</span>
		</div>
	{:else if kind === "compute"}
		<div class="flex flex-col gap-1.5">
			<span class="text-sm font-medium">Compute zone</span>
			<span class="text-muted-foreground text-xs">
				Nodes inside run once for each invocation of a compute pass, which writes each
				item's texel. Compute Input gives the invocation's texel and UV; Invocation gives
				its local and workgroup ids.
			</span>
		</div>
		{#if outputNode}
			{#each dispatchSettings as setting (setting.key)}
				{@const current =
					outputNode.data.settings?.[setting.key] ?? setting.options[0]?.value}
				<div class="flex flex-col gap-1.5">
					<span class="text-sm font-medium">{setting.label}</span>
					<Select.Root
						type="single"
						name="{zoneId}-{setting.key}"
						value={current}
						disabled={locked}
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
					name="{zoneId}-domain"
					value={domainItem?.id}
					disabled={locked}
					onValueChange={(value: string) => pickDispatch(DOMAIN_SETTING, value)}
				>
					<Select.Trigger class="w-full" title="Domain">
						{domainItem?.label ?? ""}
					</Select.Trigger>
					<Select.Content>
						{#each items as item (item.id)}
							<Select.Item value={item.id} label={item.label}
								>{item.label}</Select.Item
							>
						{/each}
					</Select.Content>
				</Select.Root>
				<span class="text-muted-foreground text-xs">
					The item whose size the dispatch covers: its texels are the ones invocations
					compute.
				</span>
			</div>
			{#if refusal}
				<span class="text-destructive text-xs" role="alert">{refusal}</span>
			{/if}
		{/if}
	{:else if kind === "simulation"}
		<div class="flex flex-col gap-1.5">
			<span class="text-sm font-medium">Simulation zone</span>
			<span class="text-muted-foreground text-xs">
				Nodes linked from the Simulation Input run once per frame, from the previous frame's
				state; each pixel keeps its own. A simulation starts from its initial values on the
				first frame, and whenever time goes back. A texture item keeps an image, which can
				be sampled anywhere.
			</span>
		</div>
	{:else}
		<div class="flex flex-col gap-1.5">
			<span class="text-sm font-medium">Repeat zone</span>
			<span class="text-muted-foreground text-xs">
				Nodes linked from the Repeat Input run once per iteration. Each state item carries a
				value from one iteration to the next.
			</span>
		</div>
	{/if}
	{#if kind === "repeat"}
		<div class="flex flex-col gap-1.5">
			<span class="text-sm font-medium">Maximum iterations</span>
			<Scrubbable
				integer
				min={0}
				readonly={locked}
				value={maxIterations}
				oninput={(e: Event & { currentTarget: HTMLInputElement }) => {
					graph.apply({
						kind: "setZoneMaxIterations",
						args: { zoneId, max: Number(e.currentTarget.value) },
					});
				}}
			/>
			<span class="text-muted-foreground text-xs">
				The iteration count is clamped to this value, so a large or animated count can't
				stall the GPU.
			</span>
		</div>
		<label class="flex items-start gap-2">
			<Checkbox
				class="mt-0.5"
				checked={inputNode?.data.unroll === true}
				disabled={locked}
				onCheckedChange={(checked: boolean) =>
					graph.apply({ kind: "setZoneUnroll", args: { zoneId, unroll: checked } })}
			/>
			<span class="flex flex-col gap-0.5">
				<span class="text-sm font-medium">Unroll</span>
				<span class="text-muted-foreground text-xs">
					Emits the body once per iteration instead of a loop, with the iteration as a
					constant, so each Index Switch on it picks its case. Needs a count fixed when
					compiling: an unlinked count, or one from a compiled group input. Up to 64
					iterations.
				</span>
			</span>
		</label>
	{/if}

	<div class="flex flex-col {sized ? 'gap-3' : 'gap-1.5'}">
		<span class="text-sm font-medium">{kind === "compute" ? "Items" : "State items"}</span>
		{#each items as item, i (item.id)}
			{@const shared = variableOf(item)}
			{@const inferred = isInferredItem(item)}
			{#snippet typePicker()}
				<TypePicker
					types={itemTypes}
					value={typeof item.type === "string" ? item.type : undefined}
					label={shared?.name ?? (inferred ? "Inferred" : undefined)}
					disabled={locked}
					class="w-24 shrink-0"
					title={shared
						? `Shares the type ${shared.name}`
						: inferred
							? "Takes the type of its initial value"
							: "Item type"}
					onpick={(type: SocketType) => {
						graph.apply({
							kind: "setZoneItemType",
							args: { zoneId, itemId: item.id, ty: type },
						});
					}}
				>
					{#snippet extra()}
						<DropdownMenu.Item
							onSelect={() => {
								graph.apply({
									kind: "setZoneItemType",
									args: { zoneId, itemId: item.id, ty: null },
								});
							}}
						>
							Inferred
							<span class="text-muted-foreground ml-auto text-xs">Initial value</span>
							<CheckIcon class={inferred ? "" : "invisible"} />
						</DropdownMenu.Item>
						{#if variables.length > 0}
							<DropdownMenu.Separator />
							<DropdownMenu.Label>Shared types</DropdownMenu.Label>
							{#each variables as variable (variable.id)}
								<DropdownMenu.Item
									onSelect={() => {
										graph.apply({
											kind: "setZoneItemType",
											args: {
												zoneId,
												itemId: item.id,
												ty: {
													variable: variable.id,
												},
											},
										});
									}}
								>
									<span class="text-xs">{variable.name}</span>
									<CheckIcon
										class="ml-auto {shared?.id === variable.id
											? ''
											: 'invisible'}"
									/>
								</DropdownMenu.Item>
							{/each}
						{/if}
					{/snippet}
				</TypePicker>
			{/snippet}
			<div class="flex flex-col gap-1">
				<div class="flex items-center gap-1">
					<Input
						aria-label="Item name"
						value={labelBuffer.get(item.id) ?? item.label}
						disabled={locked}
						oninput={(e: Event & { currentTarget: HTMLInputElement }) => {
							labelBuffer.set(item.id, e.currentTarget.value);
						}}
						onblur={() => commitLabel(item.id)}
						onkeydown={handleEnterBlur}
					/>
					{#if !sized}{@render typePicker()}{/if}
					<Button
						variant="ghost"
						size="icon-sm"
						title="Move up"
						aria-label="Move up"
						disabled={locked || i === 0}
						onclick={() =>
							graph.apply({
								kind: "moveZoneItem",
								args: { zoneId, itemId: item.id, offset: -1 },
							})}
					>
						<ArrowUpIcon />
					</Button>
					<Button
						variant="ghost"
						size="icon-sm"
						title="Move down"
						aria-label="Move down"
						disabled={locked || i === items.length - 1}
						onclick={() =>
							graph.apply({
								kind: "moveZoneItem",
								args: { zoneId, itemId: item.id, offset: 1 },
							})}
					>
						<ArrowDownIcon />
					</Button>
					<Button
						variant="ghost"
						size="icon-sm"
						title="Remove item"
						aria-label="Remove item"
						disabled={locked}
						onclick={() =>
							graph.apply({
								kind: "removeZoneItem",
								args: { zoneId, itemId: item.id },
							})}
					>
						<TrashIcon />
					</Button>
				</div>
				{#if sized}
					<div class="flex items-center gap-1">
						{@render typePicker()}
						<Select.Root
							type="single"
							name="{zoneId}-{item.id}-format"
							value={item.format ?? DEFAULT_FORMAT}
							disabled={locked}
							onValueChange={(value: string) => {
								const format = TEXTURE_FORMATS.find((f) => f === value);
								graph.apply({
									kind: "setZoneItemFormat",
									args: { zoneId, itemId: item.id, format },
								});
							}}
						>
							<Select.Trigger
								class="min-w-0 flex-1"
								title="Format it's kept in"
								aria-label="Format"
							>
								{item.format ?? "Auto"}
							</Select.Trigger>
							<Select.Content>
								<Select.Item value={DEFAULT_FORMAT} label="Auto">Auto</Select.Item>
								{#each TEXTURE_FORMATS as format (format)}
									<Select.Item value={format} label={format}>{format}</Select.Item
									>
								{/each}
							</Select.Content>
						</Select.Root>
						<Select.Root
							type="single"
							name="{zoneId}-{item.id}-size"
							value={sizeKind(item)}
							disabled={locked}
							onValueChange={(value: string) => {
								graph.apply({
									kind: "setZoneItemSize",
									args: {
										zoneId,
										itemId: item.id,
										size:
											value === "scale" || value === "pixels"
												? value
												: undefined,
									},
								});
							}}
						>
							<Select.Trigger
								class="w-24 shrink-0"
								title="Size it's kept at: its scale and pixels are inputs of the {sizeNode}"
							>
								{sizeKind(item) === "canvas"
									? "Canvas"
									: sizeKind(item) === "scale"
										? "Scale"
										: "Pixels"}
							</Select.Trigger>
							<Select.Content>
								<Select.Item value="canvas" label="Canvas">Canvas</Select.Item>
								<Select.Item value="scale" label="Scale">Scale</Select.Item>
								<Select.Item value="pixels" label="Pixels">Pixels</Select.Item>
							</Select.Content>
						</Select.Root>
					</div>
				{/if}
			</div>
		{/each}
		{#if !locked}
			<TypePicker
				types={itemTypes}
				label="Add item"
				onpick={(type: SocketType) => {
					graph.apply({ kind: "addZoneItem", args: { zoneId, ty: type } });
				}}
			>
				{#snippet extra()}
					<DropdownMenu.Item
						onSelect={() => {
							graph.apply({
								kind: "addZoneItem",
								args: { zoneId, ty: null },
							});
						}}
					>
						Inferred
						<span class="text-muted-foreground ml-auto text-xs">Initial value</span>
					</DropdownMenu.Item>
				{/snippet}
			</TypePicker>
		{/if}
	</div>
</div>
