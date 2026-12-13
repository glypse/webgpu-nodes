import type { GroupEntry } from "../generated/GroupEntry";
import type { GroupOpName, GroupOpSignatures } from "../generated/GroupOps";
import type { GroupsFile } from "../generated/GroupsFile";
import type { TextureFormat } from "../generated/TextureFormat";
import type { WgslType } from "../generated/WgslType";
import { type GroupsBackend, groupsBackend } from "./backend";
import type { GroupOperand } from "./values";
import { operandWire, Socket, TypeVar } from "./values";

/** The builder's handle, as the WebAssembly core exports it. */
type Handle = InstanceType<GroupsBackend["GroupBuilderHandle"]>;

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

/** A colour widget: `mode` is the enum input choosing among `modes`, each naming the inputs its components are. */
export type GroupWidgetOptions = {
	readonly kind: "color";
	readonly mode: string;
	readonly modes: Readonly<
		Record<
			string,
			{ readonly space: string; readonly components: readonly [string, string, string] }
		>
	>;
};

export type GroupOptions = {
	/** The group's id: stable across versions, used to refer to it. */
	readonly id: string;
	readonly label: string;
	/** The category of the add menu it's listed in. */
	readonly category: string;
	/** Other names the group is found by in search. */
	readonly aliases?: readonly string[];
	/** The menu sections it's listed under, outermost first. */
	readonly section?: readonly string[];
	/** The section of search results it's listed in. */
	readonly searchSection?: string;
	/** The widget its nodes draw, driven by its inputs (named by key). */
	readonly widget?: GroupWidgetOptions;
};

/** The input named `key` has the `type`; `default` is what group nodes hold until edited. */
export type InputOptions = {
	readonly type: WgslType | TypeVar;
	readonly label?: string;
	readonly default?: number | boolean | readonly number[];
	readonly min?: number;
	readonly max?: number;
	readonly owner?: OwnerOptions;
	readonly typeOwner?: TypeOwnerOptions;
	readonly variantsBy?: TypeVar;
	readonly compiled?: boolean;
	readonly display?: "swatch" | "wheel";
};

/** An enum input's variant: what's stored, and what it's called. */
export type VariantOptions = {
	readonly value: number;
	readonly label: string;
	/** On an enum input with `variantsBy`: the types it's offered for. */
	readonly types?: readonly WgslType[];
};

export type EnumInputOptions = {
	readonly label?: string;
	readonly variants: readonly VariantOptions[];
	/** The variant new group nodes start with. */
	readonly initial: number;
	readonly variantsBy?: TypeVar;
	readonly owner?: OwnerOptions;
	readonly typeOwner?: TypeOwnerOptions;
};

export type ToggleInputOptions = {
	readonly label?: string;
	readonly initial: boolean;
	readonly owner?: OwnerOptions;
	readonly typeOwner?: TypeOwnerOptions;
};

/** Shown only while `input` (an enum input) holds `value`. */
export type OwnerOptions = { readonly input: Socket; readonly value: number };

/** Shown only while `variable` has one of `types`. */
export type TypeOwnerOptions = { readonly variable: TypeVar; readonly types: readonly WgslType[] };

export type OutputOptions = {
	/** Omitted, the output takes the type of whatever reaches it inside. */
	readonly type?: WgslType | TypeVar;
	readonly label?: string;
};

export type FrameOptions = {
	readonly label: string;
	readonly note?: string;
};

/** A node added by `node`: its operands in order, inputs by name, settings, types and label. */
export type NodeOptions = {
	readonly operands?: readonly GroupOperand[];
	/** Each input's operands: a list, one for an input that takes one. */
	readonly inputs?: Readonly<Record<string, readonly GroupOperand[]>>;
	readonly settings?: Readonly<Record<string, string>>;
	readonly types?: Readonly<Record<string, WgslType>>;
	readonly label?: string;
};

export type MatchOptions = { readonly partial?: boolean; readonly typed?: WgslType };

export type RenderTextureItem = {
	readonly label: string;
	readonly value: GroupOperand;
	/** The type of the value drawn, when it isn't a `vec4f`. */
	readonly type?: WgslType;
	readonly format?: TextureFormat;
};

export type RenderTextureOptions = {
	readonly pixels?: GroupOperand;
	readonly scale?: GroupOperand;
	readonly like?: GroupOperand;
	readonly mips?: boolean;
};

/** How a zone item's texture is sized: in pixels, or at a scale of `like`'s (or the canvas's). */
export type ZoneSize =
	| { readonly pixels: GroupOperand }
	| { readonly scale: GroupOperand; readonly like?: GroupOperand };

/** A state item of a zone: its value starts as `initial`, and it may be a texture of its own. */
export type GroupZoneItem = {
	readonly label: string;
	readonly type: WgslType | TypeVar;
	readonly initial: GroupOperand;
	readonly format?: TextureFormat;
	readonly size?: ZoneSize;
};

/** The inside of a repeat, passes or simulation zone, while its body is described. */
export type ZoneBody = {
	/** The iteration index (or, in a simulation, the seconds since the last step). */
	readonly iteration: Socket;
	/** Adds an item; its value at the start of an iteration is the socket returned. */
	item(item: GroupZoneItem): Socket;
	/** An item's value for the next iteration. */
	set(label: string, value: GroupOperand): void;
};

/** A zone's items as it leaves the zone: each item's final value. */
export type ZoneResult = {
	get(label: string): Socket;
};

/** An enum input or checkbox of the group being described: its socket, to link or to pick a case by. */
export class EnumInput extends Socket {}

type WidthCases =
	| readonly [GroupOperand]
	| readonly [GroupOperand, GroupOperand]
	| readonly [GroupOperand, GroupOperand, GroupOperand]
	| readonly [GroupOperand, GroupOperand, GroupOperand, GroupOperand];

/** The group a call runs: its ref, and the keys and handles of its sockets. */
type CallTarget = {
	readonly reference: string;
	readonly inputs: readonly (readonly [string, string])[];
	readonly outputs: readonly (readonly [string, string])[];
};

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
			...common(options),
			type: typeWire(options.type),
			default: options.default === undefined ? undefined : operandWire(options.default),
		};
		return new Socket(native(() => this.#handle.input(key, JSON.stringify(wire))));
	}

	/** An enum input: a `u32` choosing among variants. */
	enumInput(key: string, options: EnumInputOptions): EnumInput {
		const wire = {
			...common(options),
			initial: options.initial,
			variants: options.variants.map((variant) => ({
				value: variant.value,
				label: variant.label,
				types: variant.types,
			})),
		};
		return new EnumInput(native(() => this.#handle.enumInput(key, JSON.stringify(wire))));
	}

	/** A checkbox: a `bool` input. */
	toggleInput(key: string, options: ToggleInputOptions): EnumInput {
		const wire = { ...common(options), initial: options.initial };
		return new EnumInput(native(() => this.#handle.toggleInput(key, JSON.stringify(wire))));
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

	/** A node of the type `name` with its settings, types, label and inputs, as `options` gives. */
	node(name: string, options: NodeOptions = {}): Socket {
		const wire = {
			operands: (options.operands ?? []).map(operandWire),
			inputs: Object.entries(options.inputs ?? {}).map(([key, values]) => [
				key,
				values.map(operandWire),
			]),
			settings: options.settings,
			types: options.types,
			label: options.label,
		};
		return new Socket(native(() => this.#handle.node(name, JSON.stringify(wire))));
	}

	/** The output `name` of the node `socket` belongs to (the first output is the node's socket itself). */
	out(socket: Socket, name: string): Socket {
		return new Socket(native(() => this.#handle.out(socket.handle, name)));
	}

	/** A value of type `type`, which every component of a vector takes if it's a number. */
	constant(type: WgslType, value: number | boolean | readonly number[]): Socket {
		return new Socket(
			native(() =>
				this.#handle.constant(JSON.stringify(type), JSON.stringify(operandWire(value))),
			),
		);
	}

	/** A `type` vector (or scalar) made of `components`. */
	vec(type: WgslType, components: readonly GroupOperand[]): Socket {
		return new Socket(
			native(() =>
				this.#handle.vec(JSON.stringify(type), JSON.stringify(components.map(operandWire))),
			),
		);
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

	/** A width switch whose cases all convert to `type`. */
	widthSwitchAs(type: WgslType, value: GroupOperand, cases: WidthCases): Socket {
		const wire = cases.map(operandWire);
		return new Socket(
			native(() =>
				this.#handle.widthSwitchAs(
					JSON.stringify(type),
					JSON.stringify(operandWire(value)),
					JSON.stringify(wire),
				),
			),
		);
	}

	/** A Match picking by the enum input `selector`: `cases` are keyed by variant value, all of them unless `partial`. */
	match(
		selector: EnumInput,
		cases: Readonly<Record<number, GroupOperand>>,
		options: MatchOptions = {},
	): Socket {
		const wire = Object.entries(cases).map(([value, operand]) => [
			Number(value),
			operandWire(operand),
		]);
		const typed = options.typed;
		return new Socket(
			native(() =>
				this.#handle.match(
					selector.handle,
					JSON.stringify(wire),
					JSON.stringify({ partial: options.partial ?? false, typed }),
				),
			),
		);
	}

	/** An Index Switch of `type` picking among `cases` by `index`. */
	indexSwitch(index: GroupOperand, type: WgslType, cases: readonly GroupOperand[]): Socket {
		return new Socket(
			native(() =>
				this.#handle.indexSwitch(
					JSON.stringify(operandWire(index)),
					JSON.stringify(type),
					JSON.stringify(cases.map(operandWire)),
				),
			),
		);
	}

	/** A labelled reroute: its links are drawn as tags, for a value used far from where it's made. */
	wireless(label: string, source: GroupOperand): Socket {
		return new Socket(
			native(() => this.#handle.wireless(label, JSON.stringify(operandWire(source)))),
		);
	}

	/** Runs `group` with `inputs` (by key). Returns its outputs by key. */
	call(
		group: GroupDefinition,
		inputs: Readonly<Record<string, GroupOperand>>,
		options: { readonly label?: string } = {},
	): Readonly<Record<string, Socket>> {
		const target: CallTarget = callTarget(group);
		const feeds = Object.entries(inputs).map(([key, value]) => [key, [operandWire(value)]]);
		const handles = native(() =>
			this.#handle.call(JSON.stringify(target), JSON.stringify(feeds), options.label),
		);
		const outputs: Record<string, Socket> = {};
		target.outputs.forEach(([key], index) => {
			const handle = handles[index];
			if (handle !== undefined) outputs[key] = new Socket(handle);
		});
		return outputs;
	}

	/** A Render Texture drawing `items` into textures of one size. Returns each item's texture by label. */
	renderTexture(
		items: readonly RenderTextureItem[],
		options: RenderTextureOptions = {},
	): Readonly<Record<string, Socket>> {
		const wire = items.map((item) => ({
			label: item.label,
			value: operandWire(item.value),
			type: item.type,
			format: item.format,
		}));
		const optionsWire = {
			pixels: options.pixels === undefined ? undefined : operandWire(options.pixels),
			scale: options.scale === undefined ? undefined : operandWire(options.scale),
			like: options.like === undefined ? undefined : operandWire(options.like),
			mips: options.mips ?? false,
		};
		const handles = native(() =>
			this.#handle.renderTexture(JSON.stringify(wire), JSON.stringify(optionsWire)),
		);
		const textures: Record<string, Socket> = {};
		items.forEach((item, index) => {
			const handle = handles[index];
			if (handle !== undefined) textures[item.label] = new Socket(handle);
		});
		return textures;
	}

	/** A repeat zone running `iterations` times; `body` adds its items and sets their next values. */
	repeat(iterations: GroupOperand, body: (zone: ZoneBody) => void): ZoneResult {
		return this.zone("repeat", JSON.stringify(operandWire(iterations)), body);
	}

	/** A Repeat Passes zone: its passes run `iterations` times, each item kept in a texture between them. */
	passes(iterations: GroupOperand, body: (zone: ZoneBody) => void): ZoneResult {
		return this.zone("passes", JSON.stringify(operandWire(iterations)), body);
	}

	/** A simulation zone: its step runs once a frame, each item kept per pixel from frame to frame. */
	simulation(body: (zone: ZoneBody) => void): ZoneResult {
		return this.zone("simulation", "null", body);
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
		body: (zone: ZoneBody) => void,
	): ZoneResult {
		const handle = this.#handle;
		const zone = native(() => handle.openZone(kind, iterations));
		const labels: string[] = [];
		body({
			iteration: new Socket(native(() => handle.zoneIteration(zone))),
			item: (item) => {
				const wire = {
					label: item.label,
					type: typeWire(item.type),
					initial: operandWire(item.initial),
					format: item.format,
					size: item.size === undefined ? undefined : sizeWire(item.size),
				};
				labels.push(item.label);
				return new Socket(native(() => handle.zoneItem(zone, JSON.stringify(wire))));
			},
			set: (label, value) => {
				native(() => {
					handle.zoneSet(zone, label, JSON.stringify(operandWire(value)));
				});
			},
		});
		const finals = native(() => handle.closeZone(zone));
		return {
			get(label) {
				const index = labels.indexOf(label);
				const found = finals[index];
				if (index < 0 || found === undefined)
					throw new Error(`The zone has no item "${label}".`);
				return new Socket(found);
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
	const meta = {
		aliases: options.aliases ?? [],
		section: options.section ?? [],
		searchSection: options.searchSection,
		widget: options.widget,
	};
	const handle = new (groupsBackend().GroupBuilderHandle)(
		options.id,
		options.label,
		options.category,
		JSON.stringify(meta),
	);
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

/** A standard library group, by its ref (`id@version`) or its bare id. */
export function libraryGroup(reference: string): GroupDefinition {
	const entries = JSON.parse(groupsBackend().standardLibrary()) as readonly LibraryListing[];
	const found = entries.find((entry) => entry.ref === reference || entry.id === reference);
	if (!found) throw new Error(`There is no standard library group "${reference}".`);
	const entry: GroupEntry = {
		id: found.ref,
		label: found.label,
		aliases: found.aliases,
		category: found.category,
		section: found.section,
		searchSection: found.searchSection ?? undefined,
		dependencies: found.dependencies,
		definition: found.definition,
		widget: found.widget,
	};
	return { id: found.id, entry, diagnostics: [] };
}

/** A standard library entry as the core lists it. */
export type LibraryListing = {
	readonly id: string;
	readonly ref: string;
	readonly label: string;
	readonly aliases: string[];
	readonly category: string;
	readonly section: string[];
	readonly searchSection: string | null;
	readonly dependencies: string[];
	readonly definition: GroupEntry["definition"];
	readonly widget?: GroupEntry["widget"];
};

function callTarget(group: GroupDefinition): CallTarget {
	const { definition } = group.entry;
	const sockets = (handles: GroupEntry["definition"]["inputs"]): [string, string][] =>
		handles.map((handle): [string, string] => {
			// A definition saved before sockets had keys has none.
			const key: { readonly key?: string | null } = handle;
			if (key.key == null)
				throw new Error(`The socket "${handle.label}" of "${group.id}" has no key.`);
			return [key.key, handle.id];
		});
	return {
		reference: group.entry.id,
		inputs: sockets(definition.inputs),
		outputs: sockets(definition.outputs),
	};
}

/** The fields every input kind takes: its label, limits, what shows it, and its display. */
function common(options: {
	readonly label?: string;
	readonly min?: number;
	readonly max?: number;
	readonly owner?: OwnerOptions;
	readonly typeOwner?: TypeOwnerOptions;
	readonly variantsBy?: TypeVar;
	readonly compiled?: boolean;
	readonly display?: "swatch" | "wheel";
}): Record<string, unknown> {
	return {
		label: options.label,
		min: options.min,
		max: options.max,
		owner:
			options.owner === undefined
				? undefined
				: { input: options.owner.input.handle, value: options.owner.value },
		typeOwner:
			options.typeOwner === undefined
				? undefined
				: { variable: options.typeOwner.variable.index, types: options.typeOwner.types },
		variantsBy: options.variantsBy?.index,
		compiled: options.compiled,
		display: options.display,
	};
}

function typeWire(type: WgslType | TypeVar): unknown {
	return type instanceof TypeVar ? { variable: type.index } : type;
}

function sizeWire(size: ZoneSize): unknown {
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
