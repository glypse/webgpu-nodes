import {
	coreBindings,
	defineGroup,
	EnumInput,
	GroupBuilder,
	GroupDefinitionError,
	type GroupEntry,
	groupsFile,
	libraryGroup,
	setGroupsBackend,
	Socket,
	types,
	TypeVar,
} from "$core";

/**
 * The script runner: a group script, as the JavaScript the checker strips it to,
 * runs with the core's builder and returns the groups it defines. It runs in its
 * own worker, so a script that loops or throws can't stall the editor.
 */

/** A failure, at a line (zero-based) of the JavaScript it ran, when one is known. */
export type RunError = { message: string; line?: number };

/**
 * A group a script defined: its id in the script, which names it in the project, its
 * entry, and the script's line (zero-based, of the JavaScript it ran) of its `defineGroup`.
 */
export type RunGroup = { id: string; entry: GroupEntry; line?: number };

export type RunResult = { ok: true; groups: RunGroup[] } | { ok: false; errors: RunError[] };

/** The module specifier scripts import the facade by. */
export const GROUPS_SPECIFIER = "@webgpu-nodes/groups";

/** What the facade exports to scripts, by name. */
const FACADE = {
	defineGroup,
	EnumInput,
	GroupBuilder,
	GroupDefinitionError,
	groupsFile,
	libraryGroup,
	Socket,
	TypeVar,
	types,
} as const;

type Handle = InstanceType<ReturnType<typeof coreBindings>["GroupBuilderHandle"]>;

/** Each builder handle's calls, in order, as the transpiled line they were made on. */
const callLines = new WeakMap<object, number[]>();
/** The handle the last builder call was made on: the one a failing `defineGroup` finished. */
let lastHandle: object | undefined;
/** Builder errors thrown while the script ran, with the lines of their calls. */
let failures: { error: GroupDefinitionError; lines: readonly number[] }[] = [];
/** The script line of each group a `defineGroup` call returned, by the returned group. */
const groupLines = new WeakMap<object, number>();

/** The line (zero-based) of the script's frame in a stack, or undefined when no frame is the script's. */
export function scriptLine(stack: string | undefined): number | undefined {
	if (!stack) return undefined;
	for (const frame of stack.split("\n")) {
		if (!frame.includes("blob:")) continue;
		const match = /:(\d+):\d+\)?\s*$/.exec(frame);
		if (match?.[1]) return Number(match[1]) - 1;
	}
	return undefined;
}

/** Notes a builder call: the handle it was made on, and the script line it came from. */
function noteBuilderCall(handle: object, line: number): void {
	lastHandle = handle;
	const lines = callLines.get(handle) ?? [];
	lines.push(line);
	callLines.set(handle, lines);
}

/**
 * Records the line of every builder call, on the builder class the core exports.
 * `finish` is left out: its failure names a call, which these lines locate.
 */
function recordBuilderCalls(): void {
	const prototype = coreBindings().GroupBuilderHandle.prototype;
	for (const name of Object.getOwnPropertyNames(prototype)) {
		if (name === "constructor" || name === "finish" || name === "free") continue;
		const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
		const original: unknown = descriptor?.value;
		if (typeof original !== "function") continue;
		Object.defineProperty(prototype, name, {
			...descriptor,
			value: function recorded(this: Handle, ...args: unknown[]) {
				noteBuilderCall(this, scriptLine(new Error().stack) ?? -1);
				const method = original as (this: Handle, ...rest: unknown[]) => unknown;
				return method.apply(this, args);
			},
		});
	}
}

let recording = false;

function ensureRecording(): void {
	if (recording) return;
	recording = true;
	// The facade's builder is the core's WebAssembly. Set it here rather than rely on
	// the facade's module side effect, which a bundle may drop.
	setGroupsBackend(coreBindings());
	recordBuilderCalls();
}

/** The facade a script imports: each name, and `defineGroup` wrapped to keep the failing call's lines. */
function scriptFacade(): Record<string, unknown> {
	return {
		...FACADE,
		defineGroup: (...args: Parameters<typeof defineGroup>) => {
			try {
				const group = defineGroup(...args);
				const line = scriptLine(new Error().stack);
				if (line !== undefined) groupLines.set(group, line);
				return group;
			} catch (error) {
				if (error instanceof GroupDefinitionError && lastHandle) {
					const lines = callLines.get(lastHandle) ?? [];
					failures.push({ error, lines });
				}
				throw error;
			}
		},
	};
}

/** A module, as a blob URL, that exports the facade's names from `scriptFacade`. */
function facadeModuleUrl(): string {
	const names = Object.keys(FACADE);
	const globalName = "__webgpuNodesGroups";
	Reflect.set(globalThis, globalName, scriptFacade());
	const source = names
		.map((name) => `export const ${name} = globalThis.${globalName}.${name};`)
		.join("\n");
	return URL.createObjectURL(new Blob([source], { type: "text/javascript" }));
}

function isGroupDefinition(value: unknown): value is { id: string; entry: GroupEntry } {
	return typeof value === "object" && value !== null && "id" in value && "entry" in value;
}

/** Runs the JavaScript of a script and returns the groups its exports define. */
export async function runScript(code: string): Promise<RunResult> {
	ensureRecording();
	failures = [];
	lastHandle = undefined;
	const shim = facadeModuleUrl();
	const url = URL.createObjectURL(
		new Blob([code.replaceAll(`"${GROUPS_SPECIFIER}"`, JSON.stringify(shim))], {
			type: "text/javascript",
		}),
	);
	try {
		const module = (await import(/* @vite-ignore */ url)) as Record<string, unknown>;
		if (failures.length > 0) return { ok: false, errors: builderErrors() };
		const groups: RunGroup[] = [];
		for (const value of Object.values(module)) {
			const values: unknown[] = Array.isArray(value) ? value : [value];
			for (const item of values) {
				if (isGroupDefinition(item)) {
					groups.push({ id: item.id, entry: item.entry, line: groupLines.get(item) });
				}
			}
		}
		return { ok: true, groups };
	} catch (error) {
		if (failures.length > 0) return { ok: false, errors: builderErrors() };
		const message = error instanceof Error ? error.message : String(error);
		const stack = error instanceof Error ? error.stack : undefined;
		return { ok: false, errors: [{ message, line: scriptLine(stack) }] };
	} finally {
		URL.revokeObjectURL(url);
		URL.revokeObjectURL(shim);
	}
}

function builderErrors(): RunError[] {
	return failures.flatMap(({ error, lines }) =>
		error.errors.map((callError) => {
			const line = callError.call ? lines[callError.call.index] : undefined;
			return {
				message: callError.message,
				line: line !== undefined && line >= 0 ? line : undefined,
			};
		}),
	);
}
