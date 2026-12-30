<script lang="ts">
	import {
		exportFrameworks,
		type ExportMode,
		type ExportOptions,
		type Framework,
		type Language,
		type Renderer,
		type TouchChoice,
	} from "$core";
	import { trackingBytes, trackingModels } from "$runtime";
	import { Button, Checkbox, Dialog, Input, Select, ToggleGroup } from "$theme";

	import { componentZip, exportProblem } from "../exports";
	import { getGraphManager } from "../graph-manager.svelte";
	import { getPreview } from "../preview.svelte";
	import { requirementText } from "../requirements";
	import { downloadFile } from "../utils";
	import SettingField from "./settings/SettingField.svelte";

	const graph = getGraphManager();
	const preview = getPreview();

	/** The default tag; projects have no name to derive one from yet. */
	const DEFAULT_TAG = "my-shader";

	/** The frameworks the core can wrap the element in, with their targets and tested versions. */
	const FRAMEWORKS = exportFrameworks();
	/** The target: the element alone, or the element in a framework's component. */
	type TargetId = "element" | Framework;
	const TARGET_ITEMS: { value: TargetId; label: string }[] = [
		{ value: "element", label: "Custom Element only" },
		...FRAMEWORKS.map((info) => ({ value: info.id, label: `${info.label} ${info.target}` })),
	];
	const LANGUAGES = { typescript: "TypeScript", javascript: "JavaScript" } as const;
	const MODES: Record<ExportMode, { label: string; help: string }> = {
		npm: {
			label: "npm",
			help: "The element imports the player from its package, which a site's bundler installs once for all its components.",
		},
		inline: {
			label: "Inline",
			help: "The export carries the player beside it, for a site without a bundler, or a CDN module script.",
		},
	};

	let tag = $state(DEFAULT_TAG);
	let target = $state<TargetId>("element");
	let language = $state<Language>("typescript");
	let renderers = $state<Record<Renderer, boolean>>({ webgpu: true, webgl2: false });
	let mode = $state<ExportMode>("npm");
	let touch = $state<TouchChoice>("scroll");
	let busy = $state(false);
	let error = $state<string | null>(null);

	// Each opening starts from the defaults, with the WebGL 2 fallback when the project can run on it.
	$effect(() => {
		if (preview.componentDialogOpen) {
			tag = DEFAULT_TAG;
			touch = "scroll";
			renderers.webgl2 = !graph.compatibility().some((item) => item.target === "webgl2");
			error = null;
		}
	});

	const chosen = $derived(
		(Object.keys(renderers) as Renderer[]).filter((renderer) => renderers[renderer]),
	);
	const chosenFramework = $derived(FRAMEWORKS.find((info) => info.id === target));
	// A framework without a JavaScript form is written in TypeScript, whatever language is chosen.
	const javascriptAllowed = $derived(chosenFramework?.javascript ?? true);
	/** Whether the project reads Touch or the Cursor, which is when a finger on the canvas matters. */
	const readsPointer = $derived(preview.componentDialogOpen && preview.readsPointer());
	/** Whether the project reads a Webcam: the component then asks its visitors for their camera. */
	const readsCamera = $derived(preview.componentDialogOpen && preview.readsCamera());
	const options = $derived<ExportOptions>({
		tag,
		renderers: chosen,
		language: javascriptAllowed ? language : "typescript",
		mode,
		framework: chosenFramework?.id ?? null,
		touch: readsPointer ? touch : "scroll",
	});
	/** The trackers the plan lists, when the dialog is open: the models its cameras run, and its files. */
	const shownTrackers = $derived(preview.componentDialogOpen ? preview.trackers : []);
	const cameraModels = $derived([
		...new Set(
			shownTrackers.filter((t) => t.kind === "camera").flatMap((t) => trackingModels(t)),
		),
	]);
	const fileNames = $derived(
		[
			...new Set(
				shownTrackers
					.filter((t) => t.kind !== "camera")
					.map((t) => preview.assetName(t.source)),
			),
		].join(", "),
	);
	/**
	 * MediaPipe's files and the models: the worker's own size is left out, since a site may compress
	 * it, or send no length, and a HEAD request can't say what the export carries.
	 */
	const trackingMegabytes = $derived(Math.round(trackingBytes(cameraModels) / 1e6));
	const problem = $derived(exportProblem(graph, options));
	// The incompatibilities the export would refuse: the component's, and WebGL 2's when chosen.
	const report = $derived(
		graph
			.compatibility()
			.filter((item) => item.target === "component" || chosen.includes("webgl2")),
	);

	async function start() {
		busy = true;
		error = null;
		try {
			const bytes = await componentZip(
				graph,
				options,
				(id) => graph.assetFiles.get(id),
				preview,
			);
			downloadFile(`${tag}.zip`, new Blob([bytes], { type: "application/zip" }));
			preview.componentDialogOpen = false;
		} catch (e) {
			error = e instanceof Error ? e.message : String(e);
		} finally {
			busy = false;
		}
	}
</script>

<Dialog.Root
	open={preview.componentDialogOpen}
	onOpenChange={(open: boolean) => {
		preview.componentDialogOpen = open;
	}}
>
	<Dialog.Content class="sm:max-w-md">
		<Dialog.Header>
			<Dialog.Title>Export as component</Dialog.Title>
			<Dialog.Description>
				A zip with the component's files, its assets and, when inline, the player.
			</Dialog.Description>
		</Dialog.Header>

		<fieldset disabled={busy} class="flex flex-col gap-5">
			<SettingField label="Tag" description="The element's name: lowercase, with a hyphen.">
				<Input
					bind:value={tag}
					class="font-mono"
					autocomplete="off"
					spellcheck={false}
					aria-invalid={problem !== null}
				/>
			</SettingField>

			<SettingField label="Target">
				<div class="flex flex-col gap-2">
					<Select.Root
						type="single"
						value={target}
						onValueChange={(value: string) => {
							const item = TARGET_ITEMS.find(
								(candidate) => candidate.value === value,
							);
							if (item) target = item.value;
						}}
					>
						<Select.Trigger class="w-full" aria-label="Target">
							{TARGET_ITEMS.find((item) => item.value === target)?.label ?? ""}
						</Select.Trigger>
						<Select.Content>
							{#each TARGET_ITEMS as item (item.value)}
								<Select.Item value={item.value} label={item.label}>
									{item.label}
								</Select.Item>
							{/each}
						</Select.Content>
					</Select.Root>
					{#if chosenFramework}
						<p class="text-muted-foreground text-xs">
							Tested with {chosenFramework.tested.join(", ")}
						</p>
					{/if}
				</div>
			</SettingField>

			<SettingField label="Language">
				<div class="flex flex-col gap-2">
					<ToggleGroup.Root
						type="single"
						value={options.language}
						onValueChange={(value: string) => {
							if (value in LANGUAGES) language = value as Language;
						}}
					>
						{#each Object.entries(LANGUAGES) as [id, label] (id)}
							<ToggleGroup.Item
								value={id}
								disabled={id === "javascript" && !javascriptAllowed}
							>
								{label}
							</ToggleGroup.Item>
						{/each}
					</ToggleGroup.Root>
					{#if !javascriptAllowed && chosenFramework}
						<p class="text-muted-foreground text-xs">
							{chosenFramework.label} components are written in TypeScript only.
						</p>
					{/if}
				</div>
			</SettingField>

			<SettingField
				label="Renderers"
				description="The renderers the component can draw with."
			>
				<div class="flex flex-col gap-2">
					<label class="flex items-center gap-2 text-sm">
						<Checkbox bind:checked={renderers.webgpu} />
						WebGPU
					</label>
					<label class="flex items-center gap-2 text-sm">
						<Checkbox bind:checked={renderers.webgl2} />
						WebGL 2
					</label>
				</div>
			</SettingField>

			{#if readsPointer}
				<SettingField
					label="Touch"
					description="What a finger that starts on the component does."
				>
					<ToggleGroup.Root
						type="single"
						value={touch}
						aria-label="Touch"
						onValueChange={(value: string) => {
							if (value === "scroll" || value === "draw") touch = value;
						}}
					>
						<ToggleGroup.Item value="scroll">Scroll the page</ToggleGroup.Item>
						<ToggleGroup.Item value="draw">Draw</ToggleGroup.Item>
					</ToggleGroup.Root>
					<p class="text-muted-foreground text-xs">
						{touch === "scroll"
							? "The page keeps scrolling from the component, and the browser ends a finger when the page starts to scroll."
							: "The component gets every move of a finger, and the page doesn't scroll from it."}
					</p>
				</SettingField>
			{/if}

			{#if cameraModels.length > 0}
				<SettingField
					label="Body tracking"
					description="The project tracks a visitor's body, hands or face."
				>
					<p class="text-muted-foreground text-xs" data-note="tracking">
						Body tracking adds about {trackingMegabytes} MB to the export: MediaPipe and the
						models it uses. It runs on the visitor's device: no picture is sent anywhere,
						and the component blocks MediaPipe's own usage reports to Google. The page's policy
						needs <code>'wasm-unsafe-eval'</code> in <code>script-src</code> and
						<code>blob:</code> in <code>worker-src</code>. When tracking can't run, the
						component dispatches a <code>trackingerror</code> event and gives the reason
						as its <code>trackingProblem</code>.
					</p>
				</SettingField>
			{/if}

			{#if fileNames}
				<SettingField label="Points" description="The points of a video or an image.">
					<p class="text-muted-foreground text-xs" data-note="points">
						The points of {fileNames} are saved in the export: visitors download no tracking
						model.
					</p>
				</SettingField>
			{/if}

			{#if readsCamera}
				<SettingField
					label="Camera"
					description="The project reads a Webcam. The component asks for the camera when it starts to play."
				>
					<p class="text-muted-foreground text-xs" data-note="camera">
						Its page must be secure (HTTPS) and, inside an iframe, allow it with
						<code>allow="camera"</code>. The camera stops when the component is paused,
						scrolled out of view or removed. When it can't open, the component draws a
						transparent picture, dispatches a <code>cameraerror</code> event and gives
						the reason as its <code>cameraProblem</code>.
					</p>
				</SettingField>
			{/if}

			<SettingField label="Mode">
				<div class="flex flex-col gap-2">
					<ToggleGroup.Root
						type="single"
						value={mode}
						onValueChange={(value: string) => {
							if (value === "npm" || value === "inline") mode = value;
						}}
					>
						{#each Object.entries(MODES) as [id, { label }] (id)}
							<ToggleGroup.Item value={id}>{label}</ToggleGroup.Item>
						{/each}
					</ToggleGroup.Root>
					<p class="text-muted-foreground text-xs">{MODES[mode].help}</p>
				</div>
			</SettingField>
		</fieldset>

		{#if report.length > 0}
			<div class="flex flex-col gap-2">
				<p class="text-sm font-medium">What the chosen renderers can't run</p>
				<ul class="flex flex-col gap-2">
					{#each report as item, i (i)}
						<li class="flex flex-col gap-1">
							<p class="text-xs">{requirementText(item.requirement)}</p>
							<ul class="flex flex-wrap gap-1">
								{#each item.nodes as node (`${node.path.join("/")}/${node.node}`)}
									<li class="bg-muted rounded px-2 py-0.5 text-xs">
										{graph.labelOfNode(node)}
									</li>
								{/each}
							</ul>
						</li>
					{/each}
				</ul>
			</div>
		{/if}
		{#if problem}
			<p class="text-destructive text-xs">{problem}</p>
		{/if}
		{#if busy && preview.trackingNotice}
			<p class="text-muted-foreground text-xs">{preview.trackingNotice.message}</p>
		{/if}
		{#if error}
			<p class="text-destructive text-xs">{error}</p>
		{/if}

		<Dialog.Footer>
			<Dialog.Close>
				{#snippet child({ props })}
					<Button {...props} variant="ghost">Cancel</Button>
				{/snippet}
			</Dialog.Close>
			<Button disabled={problem !== null || busy} onclick={start}>Export</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
