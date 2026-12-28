import { getContext, setContext } from "svelte";

const KEY = Symbol("mount-on-open");

/**
 * Called in a Root wrapper: its Content mounts at the first opening, as a floating layer is costly
 * and every node has some that nobody opens. It stays mounted after, for the closing animation.
 */
export function provideMountOnOpen(isOpen: () => boolean): void {
	let everOpen = $state(false);
	setContext<() => boolean>(KEY, () => everOpen || isOpen());
	$effect(() => {
		if (isOpen()) everOpen = true;
	});
}

/**
 * Called in a Content wrapper: whether its Portal may mount now. Without a
 * Root wrapper above it (bits-ui's own Root), the content always mounts.
 */
export function contentMounted(): boolean {
	return getContext<(() => boolean) | undefined>(KEY)?.() ?? true;
}
