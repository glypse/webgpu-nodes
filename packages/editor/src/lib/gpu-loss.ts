/**
 * What the preview remembers of a GPU device loss that came while a program's frame was unfinished:
 * the program (by its plan key) and when. A reload then shows the loss instead of running the
 * program again, since each reset counts against the browser, which stops giving the GPU out after
 * a few.
 */

const STORAGE_KEY = "webgpu-nodes:gpu-loss";

/** How long a recorded loss stands, if no frame finishes before. */
export const LOSS_MEMORY_MS = 5 * 60_000;

type Record = { key: string; at: number };

/** The part of `Storage` this uses. */
export type LossStorage = Pick<Storage, "getItem" | "setItem" | "removeItem">;

function storage(): LossStorage | undefined {
	try {
		return globalThis.localStorage;
	} catch {
		return undefined;
	}
}

/** Records that the device was lost while `key`'s frame ran. */
export function recordLoss(key: string, now = Date.now(), store = storage()) {
	try {
		store?.setItem(STORAGE_KEY, JSON.stringify({ key, at: now } satisfies Record));
	} catch {
		// Storage is full or refused: the loss then isn't kept across a reload.
	}
}

/** Whether a loss is recorded for `key` that is younger than `LOSS_MEMORY_MS`. */
export function lossRecorded(key: string, now = Date.now(), store = storage()): boolean {
	try {
		const text = store?.getItem(STORAGE_KEY);
		if (!text) return false;
		const value = JSON.parse(text) as Partial<Record> | null;
		if (typeof value?.key !== "string" || typeof value.at !== "number") return false;
		if (now - value.at >= LOSS_MEMORY_MS) {
			store?.removeItem(STORAGE_KEY);
			return false;
		}
		return value.key === key;
	} catch {
		return false;
	}
}

/** Forgets the recorded loss: a frame finished, or the user chose to run again. */
export function forgetLoss(store = storage()) {
	try {
		store?.removeItem(STORAGE_KEY);
	} catch {
		// Nothing to forget.
	}
}
