/**
 * Sets the colour mode before the page's first paint, as mode-watcher will
 * once the editor mounts: the stored choice, dark when nothing valid is stored,
 * and `system` following the operating system. Built to `static/mode-init.js`
 * (see `scripts/build-mode-init.ts`) and loaded classically in the head, as the
 * CSP allows scripts from 'self' only.
 */
const MODE_KEY = "mode-watcher-mode";

function initialMode(): string | null {
	try {
		return localStorage.getItem(MODE_KEY);
	} catch {
		// Storage is blocked: the default applies.
		return null;
	}
}

const mode = initialMode();
const dark =
	mode === "system" ? !matchMedia("(prefers-color-scheme: light)").matches : mode !== "light";
const root = document.documentElement;
root.classList.toggle("dark", dark);
root.style.colorScheme = dark ? "dark" : "light";
