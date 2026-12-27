import { resolve } from "$app/paths";
import type { ClientInit } from "@sveltejs/kit/hooks";

/** How long a first visit waits for its worker to take control. Past it the app starts unisolated, and nothing reloads, so no state is lost. */
const CONTROL_WAIT_MS = 5_000;

/** Set before the reload, removed once a page is isolated: a reload that doesn't isolate isn't repeated. */
const RELOADED = "webgpu-nodes:isolation-reload";

/**
 * Registers the service worker that isolates the page, and reloads once so the
 * page loads under it. Runs before the app starts, so the reload loses no state.
 *
 * A page that is neither isolated nor controlled reloads when a worker is
 * active (a hard reload comes uncontrolled with its worker active) or takes
 * control within a few seconds (a first visit). It can't loop: the reload
 * leaves a mark in `sessionStorage`, and a page that finds the mark and is
 * still not isolated (a browser that bypasses workers, a storage that refuses
 * the mark) starts the app as it is. A page under a worker that doesn't
 * isolate it, or with no worker in reach (private windows that refuse one),
 * starts unisolated without reloading.
 */
export const init: ClientInit = async () => {
	if (globalThis.crossOriginIsolated) {
		forget();
		return;
	}
	if (!("serviceWorker" in navigator) || navigator.serviceWorker.controller) return;
	if (marked()) return;
	let registration: ServiceWorkerRegistration;
	try {
		registration = await navigator.serviceWorker.register(`${resolve("/")}service-worker.js`, {
			scope: resolve("/"),
			// Pages are served with a cache lifetime, and the worker must not be taken from it.
			updateViaCache: "none",
		});
	} catch {
		return;
	}
	if (!registration.active && !(await controlled())) return;
	if (!mark()) return;
	// A reload asked for while the page is still loading can be dropped.
	if (document.readyState !== "complete") {
		await new Promise((done) => {
			addEventListener("load", done, { once: true });
		});
	}
	location.reload();
	// The reload takes a moment, and the app mustn't start in the page that is leaving.
	await new Promise<never>(() => undefined);
};

function controlled(): Promise<boolean> {
	if (navigator.serviceWorker.controller) return Promise.resolve(true);
	return new Promise((resolve) => {
		const timer = setTimeout(() => {
			resolve(false);
		}, CONTROL_WAIT_MS);
		navigator.serviceWorker.addEventListener(
			"controllerchange",
			() => {
				clearTimeout(timer);
				resolve(true);
			},
			{ once: true },
		);
	});
}

function marked(): boolean {
	try {
		return sessionStorage.getItem(RELOADED) !== null;
	} catch {
		return false;
	}
}

/** Whether the mark is set: storage that refuses it can't stop a loop, so no reload follows. */
function mark(): boolean {
	try {
		sessionStorage.setItem(RELOADED, "1");
		return true;
	} catch {
		return false;
	}
}

function forget(): void {
	try {
		sessionStorage.removeItem(RELOADED);
	} catch {
		// Nothing was set.
	}
}
