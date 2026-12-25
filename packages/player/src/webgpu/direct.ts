import type { ExportedShader } from "../exported";
import { ENCODING_WGSL } from "./present";

/** The fragment entry of a program that draws straight into a surface. */
export const DIRECT_ENTRY = "present_direct";

/**
 * A program's fragment entry, `@fragment fn NAME(in: T) -> @location(0) vec4f`, as
 * a plain function returning the colour, so the surface's encoding can follow it.
 */
const FRAGMENT =
	/@fragment\s+fn\s+(\w+)\(\s*(\w+)\s*:\s*(\w+)\s*\)\s*->\s*@location\(0\)\s*vec4f\s*\{/;

/**
 * The WGSL of `program` drawing straight into a canvas: its fragment entry
 * becomes a plain function, and the canvas encoding and a new entry follow it.
 * Undefined when the program has no WGSL, no single colour output to encode,
 * or uses `present_` names the encoding would clash with.
 */
export function directCode(program: ExportedShader): string | undefined {
	const code = program.code;
	if (code === undefined) return undefined;
	if (code.includes("present_")) return undefined;
	if (code.match(/@fragment/g)?.length !== 1) return undefined;
	const match = FRAGMENT.exec(code);
	if (!match) return undefined;
	const [header, name = "", argument = "", type = ""] = match;
	const plain = `fn ${name}(${argument}: ${type}) -> vec4f {`;
	const entry = `@fragment
fn ${DIRECT_ENTRY}(${argument}: ${type}) -> @location(0) vec4f {
	return present_color(${name}(${argument}));
}
`;
	return [
		code.slice(0, match.index),
		plain,
		code.slice(match.index + header.length),
		ENCODING_WGSL,
		entry,
	].join("\n");
}
