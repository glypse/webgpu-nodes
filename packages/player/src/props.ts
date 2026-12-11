import type { Prop, UniformValue } from "$core";

/** A prop's value as JavaScript holds it: a number, a bool, a vector's components, or an enum's variant name. */
export type PropValue = number | boolean | readonly number[] | string;

/** Whether writing the prop changes the frames drawn: only uniforms are read at draw time. */
export function isLive(prop: Prop): boolean {
	return prop.binding.kind === "uniform";
}

/**
 * The uniform value a prop's value is written as. A bool is 0 or 1; a vector
 * must have as many components as its binding says.
 */
export function uniformOf(prop: Prop, value: PropValue): UniformValue {
	if (prop.binding.kind !== "uniform") {
		throw new TypeError(`The prop "${prop.name}" is compiled into the shader, not a uniform.`);
	}
	const { components } = prop.binding;
	if (typeof value === "boolean" || typeof value === "number") {
		if (components !== 1) {
			throw new TypeError(`The prop "${prop.name}" is a vector of ${String(components)}.`);
		}
		return typeof value === "boolean" ? (value ? 1 : 0) : value;
	}
	if (typeof value === "string" || value.length !== components) {
		throw new TypeError(
			`The prop "${prop.name}" takes ${String(components)} number${components === 1 ? "" : "s"}.`,
		);
	}
	const [a = 0, b = 0, c = 0, d = 0] = value;
	switch (components) {
		case 2:
			return [a, b];
		case 3:
			return [a, b, c];
		case 4:
			return [a, b, c, d];
		default:
			throw new TypeError(
				`The prop "${prop.name}" has no ${String(components)}-component form.`,
			);
	}
}

/**
 * The value an attribute's text gives a scalar prop, or undefined when the
 * text isn't a number for it. A missing attribute is the default. A bool is
 * true when the attribute is present and not "false", as HTML's boolean
 * attributes are.
 */
export function propFromAttribute(prop: Prop, text: string | null): PropValue | undefined {
	if (prop.type.kind !== "value") return undefined;
	const { ty } = prop.type;
	if (ty === "bool") return text !== null && text !== "false";
	if (text === null) return typeof prop.default === "number" ? prop.default : undefined;
	if (text.trim() === "") return undefined;
	const number = Number(text);
	if (!Number.isFinite(number)) return undefined;
	return ty === "f32" ? number : Math.trunc(number);
}

/** The attribute text a scalar prop's value reflects to, or null to remove the attribute. */
export function attributeTextOf(value: PropValue): string | null {
	if (typeof value === "boolean") return value ? "" : null;
	if (typeof value === "number") return String(value);
	return null;
}

/** The uniforms to write for the props' values, by the names their bindings give. */
export function uniformsOf(
	props: readonly Prop[],
	values: ReadonlyMap<string, PropValue>,
): Record<string, UniformValue> {
	const uniforms: Record<string, UniformValue> = {};
	for (const prop of props) {
		if (prop.binding.kind !== "uniform") continue;
		const value: PropValue = values.get(prop.name) ?? prop.default;
		uniforms[prop.binding.name] = uniformOf(prop, value);
	}
	return uniforms;
}
