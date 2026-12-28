import { userPrefersMode } from "mode-watcher";
import { createContext } from "svelte";

import { changeMode } from "./colour-mode";

export type Theme = "light" | "dark" | "system";

/** Which renderer draws the preview: WebGPU or WebGL 2, or whichever this browser offers. */
export type RendererChoice = "auto" | "webgpu" | "webgl2";

const RENDERER_CHOICES: readonly RendererChoice[] = ["auto", "webgpu", "webgl2"];

const STORAGE_KEY = "webgpu-nodes:preferences";

/** The CSS variable the interface font is read from. */
const FONT_VARIABLE = "--font-interface";

type Stored = { font: string; renderer: RendererChoice };

/** The stored preferences, each one the default where it's missing or unreadable. */
function load(): Stored {
	const stored: Stored = { font: "", renderer: "auto" };
	try {
		const value = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "{}") as unknown;
		if (typeof value !== "object" || value === null) return stored;
		if ("font" in value && typeof value.font === "string") stored.font = value.font;
		if ("renderer" in value) {
			const renderer = RENDERER_CHOICES.find((choice) => choice === value.renderer);
			if (renderer) stored.renderer = renderer;
		}
	} catch {
		// Unreadable storage (private mode, corrupt value): use the defaults.
	}
	return stored;
}

/**
 * The user's own settings, kept in this browser rather than in projects.
 * The theme is mode-watcher's, which stores it itself.
 */
export class Preferences {
	#font = $state(load().font);
	#renderer = $state(load().renderer);

	constructor() {
		this.applyFont();
	}

	get theme(): Theme {
		return userPrefersMode.current;
	}

	set theme(value: Theme) {
		changeMode(value);
	}

	/** A CSS `font-family` list for the interface; empty for the default. */
	get font(): string {
		return this.#font;
	}

	set font(value: string) {
		this.#font = value.trim();
		this.applyFont();
		this.save();
	}

	/** The renderer the preview draws with. Changing it rebuilds the renderer. */
	get renderer(): RendererChoice {
		return this.#renderer;
	}

	set renderer(value: RendererChoice) {
		this.#renderer = value;
		this.save();
	}

	private save() {
		try {
			localStorage.setItem(
				STORAGE_KEY,
				JSON.stringify({ font: this.#font, renderer: this.#renderer }),
			);
		} catch {
			// Not persisted, but still applied for this session.
		}
	}

	private applyFont() {
		const style = document.documentElement.style;
		if (this.#font) style.setProperty(FONT_VARIABLE, `${this.#font}, sans-serif`);
		else style.removeProperty(FONT_VARIABLE);
	}
}

export const [getPreferences, setPreferences] = createContext<Preferences>();
