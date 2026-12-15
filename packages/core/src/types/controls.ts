import type { EnumVariant, NodeInputDef } from "./descriptors";
import type { InputValue } from "./node-data";
import { type SocketType, typeKind } from "./values";

/**
 * How the value of an unlinked input is edited. Each kind has its own editor
 * in a front end; a kind only needs to be added here and given an editor.
 */
export type InputControl =
	/**
	 * A number per component, kept within `min` and `max` while edited (not
	 * when linked). Scrubbing stays within `softMin` and `softMax` too, while
	 * typed values may go past them.
	 */
	| {
			kind: "number";
			min?: number;
			max?: number;
			softMin?: number;
			softMax?: number;
			compiled?: boolean;
	  }
	/** An on/off switch per component. */
	| { kind: "toggle"; compiled?: boolean }
	/** A colour swatch opening a picker; vec3f / vec4f only (linear RGB, alpha). */
	| { kind: "color" }
	/** A colour wheel and value ramp drawn on the node; vec3f / vec4f only (linear RGB, alpha). */
	| { kind: "wheel" }
	/** A choice among an enum's variants, stored as the variant's value (a u32); linked, any scalar drives it. */
	| { kind: "enum"; variants: readonly EnumVariant[] };

export type InputControlKind = InputControl["kind"];

/** A stored enum value as one of `variants`' values: the first one when it isn't one. */
export function enumValue(
	stored: InputValue | undefined,
	variants: readonly EnumVariant[],
): number | undefined {
	const raw = typeof stored === "object" ? stored.x : stored;
	const value = Math.trunc(Number(raw));
	return variants.find((v) => v.value === value)?.value ?? variants[0]?.value;
}

/** The control editing an input of resolved type `type`. */
export function inputControl(input: NodeInputDef, type: SocketType): InputControl {
	const colorKind = input.control?.kind === "color" || input.control?.kind === "wheel";
	if (colorKind && type !== "vec3f" && type !== "vec4f") {
		return { kind: "number" };
	}
	const bool = typeKind(type) === "bool";
	if (input.control && !(bool && input.control.kind === "number")) return input.control;
	return bool ? { kind: "toggle" } : { kind: "number" };
}
