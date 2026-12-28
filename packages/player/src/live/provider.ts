import type { LiveValueSource } from "../core";
import { type CursorEnv, CursorProvider } from "./cursor";

/**
 * Measures one device for a plan's live values (`frame-ir`'s `live.rs` names them and says what
 * each is). It listens only for the names it was started with, and leaves no listener after
 * `stop`.
 */
export type LiveProvider = {
	/** The value of `name` at the frame last advanced to, or `undefined` for its default. */
	value: LiveValueSource;
	/**
	 * Moves to the frame `frame` of the project: takes what the device did since the last one, one
	 * step of any queued events at most. Called again for the same frame, it does nothing: drawing
	 * a frame twice shows the same values. Only while `playing` is false does a change since
	 * (the pointer moved, a click) give the same frame new values, and then the next change in
	 * the queue is shown with it.
	 */
	advance(frame: number, playing: boolean): void;
	stop(): void;
};

/** What a host gives a provider. */
export type LiveHost = {
	/** The canvas the values are measured against, `undefined` while there is none. */
	canvas: () => HTMLCanvasElement | undefined;
	/**
	 * Called when the device changed a value the plan reads, which a paused project draws again
	 * for. Playing, the next frame shows it anyway.
	 */
	changed: () => void;
	/** The window and layout the providers listen to and measure by: the page's, unless a test says. */
	env?: CursorEnv;
};

/** The providers of the devices a plan's live names belong to, behind one source. */
export type LiveInputs = {
	source: LiveValueSource;
	/** See `LiveProvider.advance`. */
	advance(frame: number, playing: boolean): void;
	/** Removes the listeners; `source` goes on giving the last values. */
	stop(): void;
	/** Whether the listeners are on: false after `stop`. */
	running: boolean;
};

/**
 * Starts the providers the live `names` call for, or none when no name is a device's: a plan that
 * reads no live value has no listener at all.
 */
export function startLiveInputs(names: readonly string[], host: LiveHost): LiveInputs | undefined {
	const providers: LiveProvider[] = [];
	const cursor = names.filter((name) => name.startsWith("cursor."));
	if (cursor.length > 0) providers.push(new CursorProvider(cursor, host));
	if (providers.length === 0) return undefined;
	const inputs: LiveInputs = {
		running: true,
		source: (name) => {
			for (const provider of providers) {
				const value = provider.value(name);
				if (value !== undefined) return value;
			}
			return undefined;
		},
		advance: (frame, playing) => {
			for (const provider of providers) provider.advance(frame, playing);
		},
		stop: () => {
			inputs.running = false;
			for (const provider of providers) provider.stop();
		},
	};
	return inputs;
}
