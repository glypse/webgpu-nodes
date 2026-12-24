import { asset } from "$app/paths";
// The core's WASM under its built name, asked for as the page arrives: the editor's own request for it reuses this one.
import coreWasm from "$core/core.wasm?url";
import type { Handle } from "@sveltejs/kit/hooks";

import loadingShell from "./lib/loading-shell.html?raw";

/**
 * The editor's loading shell, its colour mode script and the core's WASM preload go into the
 * editor's page only: the shell covers the page until the editor mounts and removes it, and the
 * other routes never mount it. The mode script is a classic script in the head, so the shell is
 * painted in the editor's colours.
 */
export const handle: Handle = ({ event, resolve }) => {
	if (event.route.id !== "/editor") return resolve(event);
	return resolve(event, {
		transformPageChunk: ({ html }) =>
			html
				.replace(
					"</head>",
					`<link rel="preload" href="${coreWasm}" as="fetch" type="application/wasm" crossorigin="anonymous">\n\t<script src="${asset("mode-init.js")}"></script>\n\t</head>`,
				)
				.replace(/<body[^>]*>/, (open) => `${open}\n\t\t${loadingShell}`),
	});
};
