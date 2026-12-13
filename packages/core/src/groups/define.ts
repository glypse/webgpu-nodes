import type { GroupEntry } from "../generated/GroupEntry";
import type { GroupOpName, GroupOpSignatures } from "../generated/GroupOps";
import type { GroupsFile } from "../generated/GroupsFile";
import type { WgslType } from "../generated/WgslType";
import { core } from "../wasm/init";
import type { GroupOperand } from "./values";
import { operandWire, Socket, TypeVar } from "./values";

/** The builder's handle, as the WebAssembly core exports it. */
type Handle = InstanceType<ReturnType<typeof core>["GroupBuilderHandle"]>;

/** A call the builder rejected: the call's place and what it is, and the mistake. */
export type GroupCallError = {
	readonly call: {
		readonly index: number;
		readonly method: string;
		readonly args: string;
	} | null;
	readonly message: string;
};

/** A problem or warning the core finds in the group, with the node or link it is on. */
export type GroupDiagnostic = {
	readonly severity: "error" | "warning";
	readonly code: string;
	readonly message: string;
	readonly path: readonly string[];
	readonly node_id?: string;
	readonly edge_id?: string;
};

/** Why a group doesn't define: every mistake, each naming the call it's in. */
export class GroupDefinitionError extends Error {
	readonly errors: readonly GroupCallError[];
	readonly diagnostics: readonly GroupDiagnostic[];

	constructor(failure: {
		errors: readonly GroupCallError[];
		diagnostics: readonly GroupDiagnostic[];
	}) {
		super(
			failure.errors
				.map((error) =>
					error.call
						? `${error.call.method}(${error.call.args}), call ${String(error.call.index)}: ${error.message}`
						: error.message,
				)
				.join("\n"),
		);
		this.name = "GroupDefinitionError";
		this.errors = failure.errors;
		this.diagnostics = failure.diagnostics;
	}
}

/** A group defined in code: its entry, the file an import takes, and its warnings. */
export type GroupDefinition = {
	readonly id: string;
	readonly entry: GroupEntry;
	readonly diagnostics: readonly GroupDiagnostic[];
};

export type GroupOptions = {
	/** The group's id: stable across versions, used to refer to it. */
	readonly id: string;
	readonly label: string;
	/** The category of the add menu it's listed in. */
	readonly category: string;
};

export type InputOptions = {
	readonly type: WgslType | TypeVar;
	readonly label?: string;
	/** What group nodes hold until edited. */
	readonly default?: number | boolean | readonly number[];
	readonly min?: number;
	readonly max?: number;
};

export type OutputOptions = {
	/** Omitted, the output takes the type of whatever reaches it inside. */
	readonly type?: WgslType | TypeVar;
	readonly label?: string;
};

export type FrameOptions = {
	readonly label: string;
	readonly note?: string;
};

/** A state item of a zone: its value starts as `initial`, and it may be a texture of its own. */
export type ZoneItem = {
	readonly label: string;
	readonly type: WgslType | TypeVar;
	readonly initial: GroupOperand;
	readonly size?:
		| { readonly pixels: GroupOperand }
		| { readonly scale: GroupOperand; readonly like?: GroupOperand };
};

/** The inside of a repeat, passes or simulation zone, while its body is described. */
export type ZoneBody = {
	/** The iteration index (or, in a simulation, the seconds since the last step). */
	readonly iteration: Socket;
	/** An item's value at the start of the iteration. */
	state(label: string): Socket;
	/** An item's value for the next iteration. */
	set(label: string, value: GroupOperand): void;
};

/** A zone's items as it leaves the zone: each item's final value. */
export type ZoneResult = {
	get(label: string): Socket;
};

type WidthCases =
	| readonly [GroupOperand]
	| readonly [GroupOperand, GroupOperand]
	| readonly [GroupOperand, GroupOperand, GroupOperand]
	| readonly [GroupOperand, GroupOperand, GroupOperand, GroupOperand];

/**
 * Describes one group. Each method records a call into the Rust builder, which
 * runs it at once; `defineGroup` checks the result when the description ends.
 */
export class GroupBuilder {
	readonly #handle: Handle;

	constructor(handle: Handle) {
		this.#handle = handle;
	}

	/** A type several sockets share, decided per node among `types`. */
	typeVariable(key: string, name: string, types: readonly WgslType[]): TypeVar {
		return new TypeVar(
			native(() => this.#handle.typeVariable(key, name, JSON.stringify(types))),
		);
	}

	/** An input of the group: its socket is linked from the Group Input node where it's used. */
	input(key: string, options: InputOptions): Socket {
		const wire = {
			type: typeWire(options.type),
			label: options.label,
			default: options.default === undefined ? undefined : operandWire(options.default),
			min: options.min,
			max: options.max,
		};
		return new Socket(native(() => this.#handle.input(key, JSON.stringify(wire))));
	}

	/** An output of the group, fed by `source`. */
	output(key: string, source: GroupOperand, options: OutputOptions = {}): void {
		const wire = {
			type: options.type === undefined ? undefined : typeWire(options.type),
			label: options.label,
		};
		native(() => {
			this.#handle.output(key, JSON.stringify(operandWire(source)), JSON.stringify(wire));
		});
	}

	/** A node of the type `name`, fed by its operands in the order its inputs take them. */
	op<K extends GroupOpName>(name: K, ...operands: GroupOpSignatures[K]): Socket {
		const wire = (operands as readonly GroupOperand[]).map(operandWire);
		return new Socket(native(() => this.#handle.op(name, JSON.stringify(wire))));
	}

	/** The case of `cases` (by component count, one to four) `value`'s type picks. */
	widthSwitch(value: GroupOperand, cases: WidthCases): Socket {
		const wire = cases.map(operandWire);
		return new Socket(
			native(() =>
				this.#handle.widthSwitch(JSON.stringify(operandWire(value)), JSON.stringify(wire)),
			),
		);
	}

	/** A repeat zone running `iterations` times, carrying `items`; `body` sets their next values. */
	repeat(
		iterations: GroupOperand,
		items: readonly ZoneItem[],
		body: (zone: ZoneBody) => void,
	): ZoneResult {
		return this.zone("repeat", JSON.stringify(operandWire(iterations)), items, body);
	}

	/** A Repeat Passes zone: its passes run `iterations` times, each item kept in a texture between them. */
	passes(
		iterations: GroupOperand,
		items: readonly ZoneItem[],
		body: (zone: ZoneBody) => void,
	): ZoneResult {
		return this.zone("passes", JSON.stringify(operandWire(iterations)), items, body);
	}

	/** A simulation zone: its step runs once a frame, each item kept per pixel from frame to frame. */
	simulation(items: readonly ZoneItem[], body: (zone: ZoneBody) => void): ZoneResult {
		return this.zone("simulation", "null", items, body);
	}

	/** Nodes added in `body` sit in a frame around them; returns what `body` returns. */
	frame<T>(options: FrameOptions, body: () => T): T {
		native(() => {
			this.#handle.beginFrame(JSON.stringify(options));
		});
		const result = body();
		native(() => {
			this.#handle.endFrame();
		});
		return result;
	}

	private zone(
		kind: "repeat" | "passes" | "simulation",
		iterations: string,
		items: readonly ZoneItem[],
		body: (zone: ZoneBody) => void,
	): ZoneResult {
		const wire = items.map((item) => ({
			label: item.label,
			type: typeWire(item.type),
			initial: operandWire(item.initial),
			size: item.size === undefined ? undefined : sizeWire(item.size),
		}));
		const handle = this.#handle;
		const zone = native(() => handle.openZone(kind, iterations, JSON.stringify(wire)));
		body({
			iteration: new Socket(native(() => handle.zoneIteration(zone))),
			state: (label) => new Socket(native(() => handle.zoneState(zone, label))),
			set: (label, value) => {
				native(() => {
					handle.zoneSet(zone, label, JSON.stringify(operandWire(value)));
				});
			},
		});
		const finals = native(() => handle.closeZone(zone));
		const labels = items.map((item) => item.label);
		return {
			get(label) {
				const index = labels.indexOf(label);
				const handle = finals[index];
				if (index < 0 || handle === undefined)
					throw new Error(`The zone has no item "${label}".`);
				return new Socket(handle);
			},
		};
	}
}

/**
 * Defines a node group. `build` describes it through the builder; the Rust
 * builder checks it as an import does, and this throws a `GroupDefinitionError`
 * naming each call that's wrong.
 */
export function defineGroup(
	options: GroupOptions,
	build: (g: GroupBuilder) => void,
): GroupDefinition {
	const handle = new (core().GroupBuilderHandle)(options.id, options.label, options.category);
	build(new GroupBuilder(handle));
	const result = JSON.parse(native(() => handle.finish())) as {
		entry: GroupEntry;
		diagnostics: GroupDiagnostic[];
	};
	return { id: options.id, entry: result.entry, diagnostics: result.diagnostics };
}

/** The file an import takes: the groups it holds. */
export function groupsFile(definitions: readonly GroupDefinition[]): GroupsFile {
	return { groups: definitions.map((definition) => definition.entry), assets: [] };
}

function typeWire(type: WgslType | TypeVar): unknown {
	return type instanceof TypeVar ? { variable: type.index } : type;
}

function sizeWire(size: NonNullable<ZoneItem["size"]>): unknown {
	if ("pixels" in size) return { pixels: operandWire(size.pixels) };
	return {
		scale: operandWire(size.scale),
		like: size.like === undefined ? undefined : operandWire(size.like),
	};
}

/** Runs a builder call; a rejected call's failure is typed as a `GroupDefinitionError`. */
function native<T>(run: () => T): T {
	try {
		return run();
	} catch (error) {
		const failure = failureOf(error);
		if (failure) throw new GroupDefinitionError(failure);
		throw error;
	}
}

function failureOf(
	error: unknown,
): { errors: GroupCallError[]; diagnostics: GroupDiagnostic[] } | undefined {
	if (!(error instanceof Error)) return undefined;
	try {
		const parsed: unknown = JSON.parse(error.message);
		if (
			typeof parsed === "object" &&
			parsed !== null &&
			"errors" in parsed &&
			Array.isArray(parsed.errors)
		) {
			return parsed as { errors: GroupCallError[]; diagnostics: GroupDiagnostic[] };
		}
	} catch {
		return undefined;
	}
	return undefined;
}
