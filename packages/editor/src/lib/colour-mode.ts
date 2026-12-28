import { mode, setMode } from "mode-watcher";
import { flushSync } from "svelte";

import type { Theme } from "./preferences.svelte";

/**
 * Changes the colour mode at once, with no element's colours animating to the new ones.
 * mode-watcher can do this, but it also does as the page starts, and a style that matches every
 * element has the browser style the whole page again each time it comes or goes.
 */
export function changeMode(next: Theme): void {
	const style = document.createElement("style");
	style.textContent = "* { transition: none !important; }";
	document.head.append(style);
	setMode(next);
	flushSync();
	// Reading a style has the new colours computed while the style still holds.
	getComputedStyle(document.body).getPropertyValue("color");
	style.remove();
}

/** Switches between the light and the dark mode. */
export function toggleMode(): void {
	changeMode(mode.current === "dark" ? "light" : "dark");
}
