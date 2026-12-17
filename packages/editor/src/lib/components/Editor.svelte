<script lang="ts">
	import { planPasses, type RenderPlan, type ShaderOptions } from "$core";
	import { setDisplayGamut } from "$theme";
	import { untrack } from "svelte";

	import { getDevTools } from "../dev-tools.svelte";
	import { getGraphManager } from "../graph-manager.svelte";
	import { getPreferences } from "../preferences.svelte";
	import { getPreview } from "../preview.svelte";
	import ComponentExportDialog from "./ComponentExportDialog.svelte";
	import LiveBridgeDialog from "./LiveBridgeDialog.svelte";
	import NodeSheet from "./NodeSheet.svelte";
	import VideoExportDialog from "./VideoExportDialog.svelte";
	import ScreenLayout from "./screen/ScreenLayout.svelte";
	import SettingsDialog from "./settings/SettingsDialog.svelte";

	let { class: className }: { class?: string } = $props();

	const graph = getGraphManager();
	const preview = getPreview();
	const preferences = getPreferences();
	const devTools = getDevTools();
	$effect(() => {
		preview.setBackendChoice(preferences.renderer);
	});
	setDisplayGamut(() => graph.settings.colorSpace);

	// Undo history: record a step once the documents stop changing for a
	// moment, so a drag or a scrub becomes one step. Node/edge arrays, the
	// settings and the assets are reassigned on every change, which is what
	// this effect tracks.
	const HISTORY_DEBOUNCE_MS = 300;
	$effect(() => {
		const tracked: unknown[] = [...graph.project.definitions.values()].map((doc) => [
			doc.nodes,
			doc.edges,
			doc.label,
			doc.locked,
			doc.typeVariables,
			doc.inputs,
			doc.outputs,
			doc.defaults,
		]);
		if (tracked.length === 0) return;
		tracked.push(graph.settings, graph.assets);
		const timer = setTimeout(() => {
			graph.apply({ kind: "recordHistory" });
		}, HISTORY_DEBOUNCE_MS);
		return () => {
			clearTimeout(timer);
		};
	});

	// Track the shader-relevant hash to avoid regenerating on position changes.
	// Only hash the reachable subgraph so edits to disconnected nodes or unused
	// group definitions don't trigger unnecessary shader regeneration.
	let prevHash = "";
	let prevCode = "";
	/** The shader hash (`GraphModel.planShaderHash`) of the plan shown. */
	let shownHash: string | undefined;

	// The values of every unlocked document are uniforms: editing them only
	// changes the uniforms, while the fragment (and its compiled pipeline)
	// stays the same, whichever document is shown. Tying this to the graph
	// areas would recompile the shader on every navigation.
	const uniformScopes = $derived(graph.editableScopes());

	// Plans are made for the backend the renderer draws with: WebGL 2 needs each pass's GLSL.
	$effect(() => {
		const kind = preview.backend;
		if (kind === undefined) {
			preview.prepare();
			return;
		}
		const shader: ShaderOptions = { uniformScopes, glsl: kind === "webgl2" };
		const reachable = `${kind}|${uniformScopes.join(",")}|${graph.reachableShaderHash()}`;
		if (reachable === prevHash) return;
		prevHash = reachable;
		const shaderHash = () =>
			`${kind}|${uniformScopes.join(",")}|${graph.planShaderHash(shader)}`;
		if (shownHash === shaderHash()) {
			preview.updateUniforms(graph.planUniformChanges(shader));
			return;
		}
		let generated: RenderPlan;
		try {
			generated = graph.renderPlan(shader);
			// A plan made earlier is given again with the values it was made with.
			Object.assign(generated.uniforms, graph.planUniformChanges(shader));
		} catch (error) {
			// Keep the last valid shader (e.g. the graph briefly contains a cycle).
			console.error("[shader] generation failed", error);
			return;
		}
		shownHash = shaderHash();
		const report =
			kind === "webgl2" ? graph.compatibility().filter((i) => i.target === "webgl2") : [];
		preview.setSource(generated, `${kind}|${graph.planKey(shader)}`, report);
		const code = planPasses(generated.passes)
			.map((p) => `// ${p.writes.join(", ")}\n${p.program.code}`)
			.join("\n");
		if (devTools.enabled && code !== prevCode) {
			console.groupCollapsed("[shader debug]");
			console.log("// Compiled passes:\n", code);
			console.groupEnd();
		}
		prevCode = code;
	});

	// Media are decoded from the assets' files, which change outside the model.
	$effect(() => {
		const files = graph.assetFiles;
		for (const asset of graph.assets) files.get(asset.id);
		preview.setMediaFiles((id) => files.get(id));
	});

	// Audio is analysed as the project changes, and played with the clock; microphone Audio Ins run live.
	$effect(() => {
		// Reads the content revision, so the analysis follows every edit.
		// eslint-disable-next-line @typescript-eslint/no-unused-expressions
		graph.contentRevision;
		const sources = graph.assets.flatMap((asset) => {
			const file = asset.kind === "audio" ? graph.assetFiles.get(asset.id) : undefined;
			return file ? [{ id: asset.id, mime: asset.mime, file }] : [];
		});
		untrack(() => {
			preview.setAudio(graph.getProjectJson(), sources);
		});
	});

	// A node's sheet goes with it.
	$effect(() => {
		if (graph.sheetNodeId && !graph.resolveNode(graph.sheetNodeId)) graph.sheetNodeId = null;
	});

	// The canvas renders at a fixed size, or at the size of the preview area
	// last used, keeping its size while no preview area is laid out.
	const resolution = $derived(
		graph.settings.canvas.followPreview
			? (preview.paneSize ?? untrack(() => preview.output.size))
			: { width: graph.settings.canvas.width, height: graph.settings.canvas.height },
	);
	$effect(() => {
		preview.configure(resolution, graph.settings.colorSpace);
	});

	const fps = $derived(graph.settings.timing.fps);
	const realtime = $derived(graph.settings.timing.realtime);
	$effect(() => {
		const timing = { fps, realtime };
		// Setting it reads the playback state, which mustn't run this again.
		untrack(() => {
			preview.setTiming(timing);
		});
	});

	/** Keys acting on the whole editor, whichever area is under the pointer. */
	function handleKeydown(event: KeyboardEvent) {
		const target = event.target as HTMLElement | null;
		// A focused control keeps its own keys (Space presses a button).
		if (target?.closest("input, textarea, select, button, [contenteditable], [role=menuitem]"))
			return;
		const mod = event.metaKey || event.ctrlKey;
		const key = event.key.toLowerCase();
		if (mod && (key === "z" || key === "y")) {
			event.preventDefault();
			if (key === "y" || event.shiftKey) graph.apply({ kind: "redo" });
			else graph.apply({ kind: "undo" });
			return;
		}
		if (mod || event.altKey) return;
		const playback: Record<string, () => void> = {
			" ": () => {
				preview.toggle();
			},
			",": () => {
				preview.step(-1);
			},
			".": () => {
				preview.step(1);
			},
			Home: () => {
				preview.seek(0);
			},
		};
		const action = playback[event.key];
		if (!action) return;
		event.preventDefault();
		action();
	}
</script>

<svelte:window onkeydown={handleKeydown} />

<div class={className}>
	<ScreenLayout />
</div>

<NodeSheet />
<SettingsDialog />
<VideoExportDialog />
<ComponentExportDialog />
<LiveBridgeDialog />
