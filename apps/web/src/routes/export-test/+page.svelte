<script lang="ts">
	// The export of the root-interface fixture, written by scripts/generate-export-fixture.ts.
	// `?count=N` draws N elements on one page, each with its own gain (so its own colour), and
	// `?size=P` sets each element's width in pixels; `?renderer=auto|webgpu|webgl2` picks the backend.
	import "./generated/export-fixture";
	import { onMount } from "svelte";

	const RENDERERS = ["auto", "webgpu", "webgl2"];
	const params = new URLSearchParams(window.location.search);
	const requested = params.get("renderer") ?? "auto";
	const renderer = RENDERERS.includes(requested) ? requested : "auto";
	const count = Math.max(1, Math.min(256, Number(params.get("count") ?? 1) || 1));
	const width = Math.max(8, Number(params.get("size") ?? 160) || 160);
	const height = Math.round((width * 9) / 16);
	const gains = Array.from({ length: count }, (_, i) =>
		count === 1 ? 0.5 : Number(((i + 1) / (count + 1)).toFixed(4)),
	);

	let elements: (HTMLElement & { readonly drawnWith?: string })[] = $state([]);
	const errors: string[] = [];

	/** The centre pixel of element `index`'s canvas as RGBA bytes, or null until the canvas is sized. */
	function centrePixel(index: number): number[] | null {
		const canvas = elements[index]?.shadowRoot?.querySelector("canvas");
		if (!canvas?.width) return null;
		const copy = document.createElement("canvas");
		copy.width = canvas.width;
		copy.height = canvas.height;
		const context = copy.getContext("2d", { willReadFrequently: true });
		if (!context) return null;
		context.drawImage(canvas, 0, 0);
		const { data } = context.getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1);
		return [...data];
	}

	onMount(() => {
		for (const el of elements) {
			el.addEventListener("error", (event: Event) => {
				errors.push((event as CustomEvent<{ message: string }>).detail.message);
			});
		}
		Object.assign(window, {
			exportTest: {
				count,
				gains,
				centrePixel,
				errors,
				drawnWith: (index: number) => elements[index]?.drawnWith ?? null,
				failed: (index: number) => elements[index]?.hasAttribute("failed") ?? false,
			},
		});
	});
</script>

<svelte:head><title>Export test</title></svelte:head>

<main class="p-0" style="display:flex;flex-wrap:wrap;align-content:flex-start">
	{#each gains as gain, index (index)}
		<export-fixture
			bind:this={elements[index]}
			{renderer}
			{gain}
			style="display:block;width:{width}px;height:{height}px"
		></export-fixture>
	{/each}
</main>
