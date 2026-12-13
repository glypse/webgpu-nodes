import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

import { type GroupDefinition, GroupDefinitionError } from "$core";

/** A group a source file defines, with the file it came from. */
export type SourceGroup = { readonly file: string; readonly definition: GroupDefinition };

/** A problem loading a source file: its line when the stack says, and what went wrong. */
export type SourceError = {
	readonly file: string;
	readonly line?: number;
	readonly message: string;
};

/** Whether a path is one this CLI builds from: TypeScript or JavaScript source. */
export function isSource(path: string): boolean {
	return /\.(?:[cm]?[jt]s)$/.test(path);
}

let typeScriptReady: Promise<void> | undefined;

/**
 * Lets Node import TypeScript source. Bun runs it as it is; Node strips the types
 * with Amaro (Node's own stripper, as a package), which keeps line numbers, so a
 * builder error still points at the line that made the call.
 */
export function enableTypeScript(): Promise<void> {
	typeScriptReady ??= (async () => {
		if ((globalThis as { Bun?: unknown }).Bun === undefined) await import("amaro/strip");
	})();
	return typeScriptReady;
}

/**
 * Imports each file and collects the groups it exports: its default export and
 * its named exports that are `defineGroup` results. A file that fails to load or
 * whose builder calls fail becomes an error naming its line.
 */
export async function loadSources(
	files: readonly string[],
): Promise<{ groups: SourceGroup[]; errors: SourceError[] }> {
	await enableTypeScript();
	const groups: SourceGroup[] = [];
	const errors: SourceError[] = [];
	for (const input of files) {
		const file = resolve(input);
		try {
			const namespace = (await import(pathToFileURL(file).href)) as Record<string, unknown>;
			for (const value of Object.values(namespace)) {
				if (isGroupDefinition(value)) groups.push({ file, definition: value });
			}
		} catch (error) {
			errors.push(...errorsOf(error, file));
		}
	}
	return { groups, errors };
}

function isGroupDefinition(value: unknown): value is GroupDefinition {
	return (
		typeof value === "object" &&
		value !== null &&
		"id" in value &&
		typeof value.id === "string" &&
		"entry" in value &&
		typeof value.entry === "object"
	);
}

/** Every problem a failed import reports, each on the line of the file it is in. */
function errorsOf(error: unknown, file: string): SourceError[] {
	if (error instanceof GroupDefinitionError) {
		const line = lineIn(error.stack, file);
		return error.errors.map((callError) => ({
			file,
			...(line === undefined ? {} : { line }),
			message: callError.call
				? `${callError.call.method}(${callError.call.args}), call ${String(callError.call.index)}: ${callError.message}`
				: callError.message,
		}));
	}
	const message = error instanceof Error ? error.message : String(error);
	const line = error instanceof Error ? lineIn(error.stack, file) : undefined;
	return [{ file, ...(line === undefined ? {} : { line }), message }];
}

/** The first line of `file` in a stack trace; Node names a file by its URL, Bun by its path. */
function lineIn(stack: string | undefined, file: string): number | undefined {
	if (!stack) return undefined;
	const href = pathToFileURL(file).href;
	for (const frame of stack.split("\n")) {
		if (!frame.includes(file) && !frame.includes(href)) continue;
		const match = /:(\d+):\d+\)?$/.exec(frame.trim());
		if (match) return Number(match[1]);
	}
	return undefined;
}
