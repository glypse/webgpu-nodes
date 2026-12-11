<script lang="ts">
	// The export of the root-interface fixture, written by scripts/generate-export-fixture.ts.
	import "./loader";
	import "./generated/element";
	import { onMount } from "svelte";

	const RENDERERS = ["auto", "webgpu", "webgl2"];
	const requested = new URLSearchParams(window.location.search).get("renderer") ?? "auto";
	const renderer = RENDERERS.includes(requested) ? requested : "auto";

	let element: (HTMLElement & { readonly drawnWith?: string }) | undefined = $state();

	/** The centre pixel of the element's canvas as RGBA bytes, or null until the canvas is sized. */
	function centrePixel(): number[] | null {
		const canvas = element?.shadowRoot?.querySelector("canvas");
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
		const errors: string[] = [];
		const el = element;
		el?.addEventListener("error", (event: Event) => {
			errors.push((event as CustomEvent<{ message: string }>).detail.message);
		});
		Object.assign(window, {
			exportTest: {
				centrePixel,
				errors,
				drawnWith: () => el?.drawnWith ?? null,
				failed: () => el?.hasAttribute("failed") ?? false,
			},
		});
	});
</script>

<svelte:head><title>Export test</title></svelte:head>

<main class="p-0">
	<export-fixture
		bind:this={element}
		{renderer}
		gain="0.5"
		style="display:block;width:512px;height:288px"
	></export-fixture>
</main>
