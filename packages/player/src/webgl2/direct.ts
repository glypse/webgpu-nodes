import { ENCODING_GLSL } from "./present";

/** The output a direct fragment writes its encoded colour to: `present_` names are the encoding's. */
const OUTPUT = "present_out";

/** A fragment's one colour output, `out vec4 NAME;`, with or without its location. */
const COLOUR_OUTPUT = /(?:layout\s*\(\s*location\s*=\s*0\s*\)\s*)?\bout\s+vec4\s+(\w+)\s*;/;

/**
 * The GLSL fragment of a program drawing straight into the canvas: its `main` is
 * renamed, its colour output becomes a plain global, and a new `main` encodes that
 * colour for the canvas, as a present does. Undefined when the source has no single
 * colour output and a single `main` to rename, or uses `present_` names.
 */
export function directFragment(source: string): string | undefined {
	if (source.includes("present_")) return undefined;
	if (source.match(/\bout\s+/g)?.length !== 1) return undefined;
	if (source.match(/\bvoid\s+main\s*\(/g)?.length !== 1) return undefined;
	const output = COLOUR_OUTPUT.exec(source);
	const name = output?.[1];
	if (!output || name === undefined) return undefined;
	const body =
		source.slice(0, output.index) +
		`vec4 ${name};` +
		source.slice(output.index + output[0].length);
	const renamed = body.replace(/\bvoid\s+main\s*\(\s*\)/, "void program_main()");
	return [
		renamed,
		`layout(location = 0) out vec4 ${OUTPUT};`,
		ENCODING_GLSL,
		`void main() {`,
		`\tprogram_main();`,
		`\t${OUTPUT} = present_color(${name});`,
		`}`,
		``,
	].join("\n");
}
