/**
 * Adds the isolation headers to the app's pages and workers, which GitHub Pages can't
 * send. Everything else passes through untouched, and nothing is cached, so a
 * deploy is picked up by the next load.
 */

const worker = globalThis as unknown as ServiceWorkerGlobalScope;

/**
 * `require-corp`, not `credentialless`: the app loads nothing cross-origin (its CSP allows only its own origin, data and blob), and
 * `credentialless` isn't confirmed in Safari.
 */
const ISOLATION = {
	"Cross-Origin-Opener-Policy": "same-origin",
	"Cross-Origin-Embedder-Policy": "require-corp",
} as const;

// Taking control at once matters: the page's first load is the only one that waits for it.
worker.addEventListener("install", () => {
	void worker.skipWaiting();
});

worker.addEventListener("activate", (event) => {
	event.waitUntil(worker.clients.claim());
});

worker.addEventListener("fetch", (event) => {
	const { mode, destination } = event.request;
	// An isolated page refuses a worker whose own script lacks the policy, even from its origin.
	if (mode !== "navigate" && !destination.endsWith("worker")) return;
	event.respondWith(isolated(event.request));
});

/**
 * A navigation's redirect mode is manual, so a redirect comes back opaque and
 * goes to the browser unchanged: the worker sees the hop it lands on.
 */
async function isolated(request: Request): Promise<Response> {
	const response = await fetch(request);
	if (response.type === "opaqueredirect") return response;
	const headers = new Headers(response.headers);
	for (const [name, value] of Object.entries(ISOLATION)) headers.set(name, value);
	return new Response(response.body, {
		status: response.status,
		statusText: response.statusText,
		headers,
	});
}
