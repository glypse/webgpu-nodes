import { isBuffer, isShared, isTexture, SOCKET_TYPES, type SocketType, WGSL_TYPES } from "$core";

/**
 * Open a context menu at a point (client coordinates) from code, exactly as
 * a right-click there would: its trigger positions the menu from the event.
 */
export function openContextMenuAt(trigger: HTMLElement, x: number, y: number) {
	trigger.dispatchEvent(
		new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: x, clientY: y }),
	);
}

/** Trigger a browser download of `blob`. */
export function downloadFile(filename: string, blob: Blob) {
	const url = URL.createObjectURL(blob);
	const a = document.createElement("a");
	a.href = url;
	a.download = filename;
	a.click();
	URL.revokeObjectURL(url);
}

/** Ask the user for files; resolves with none when they cancel. */
export function pickFiles(opts: { accept: string; multiple?: boolean }): Promise<File[]> {
	return new Promise((resolve) => {
		const input = document.createElement("input");
		input.type = "file";
		input.accept = opts.accept;
		if (opts.multiple) input.multiple = true;
		input.onchange = () => {
			resolve(Array.from(input.files ?? []));
		};
		input.oncancel = () => {
			resolve([]);
		};
		input.click();
	});
}

/** What the file picker accepts for media assets. */
export const MEDIA_ACCEPT = "image/*,video/*,audio/*";

/** The drag data type of an asset dragged from the Assets area, holding its id. */
export const ASSET_DRAG_TYPE = "application/x-webgpu-nodes-asset";

/** The socket types a picker offers for a value: every type but a buffer, which only a link gives. */
export const OFFERED_SOCKET_TYPES: readonly SocketType[] = SOCKET_TYPES.filter(
	(type) => !isBuffer(type),
);

/** The socket types a group's input or output can take: a buffer is passed through one. */
export const GROUP_SOCKET_TYPES: readonly SocketType[] = SOCKET_TYPES;

/** An item kept between frames or iterations: a value, a texture or a buffer. */
export const KEPT_ITEM_TYPES: readonly SocketType[] = [
	...OFFERED_SOCKET_TYPES,
	...SOCKET_TYPES.filter(isBuffer),
];

/** A compute zone's item: a value written to a texture, or a buffer. */
export const COMPUTE_ITEM_TYPES: readonly SocketType[] = [
	...WGSL_TYPES,
	...SOCKET_TYPES.filter(isBuffer),
];

/** The socket types a project input can take: every offered type but a texture or workgroup memory, which have no value to edit. */
export const PROJECT_INPUT_TYPES = OFFERED_SOCKET_TYPES.filter(
	(type) => !isTexture(type) && !isShared(type),
);
