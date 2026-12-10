import { ProgramError } from "../backend";
import { created } from "./context";
import { glslDiagnostics } from "./diagnostics";

/**
 * Compiles and links a vertex and a fragment stage; a failure throws a `ProgramError` over the stage's
 * source. The internal passes (mips, media, present) use it too, so their failures are the same kind.
 */
export function linkProgram(
	gl: WebGL2RenderingContext,
	vertexSource: string,
	fragmentSource: string,
): WebGLProgram {
	const vertex = compileStage(gl, gl.VERTEX_SHADER, vertexSource);
	const fragment = compileStage(gl, gl.FRAGMENT_SHADER, fragmentSource);
	const program = created(gl.createProgram(), "a WebGL program");
	gl.attachShader(program, vertex);
	gl.attachShader(program, fragment);
	gl.linkProgram(program);
	gl.deleteShader(vertex);
	gl.deleteShader(fragment);
	if (gl.getProgramParameter(program, gl.LINK_STATUS)) return program;
	const log = gl.getProgramInfoLog(program) ?? "";
	gl.deleteProgram(program);
	throw new ProgramError(glslDiagnostics(log), fragmentSource);
}

function compileStage(gl: WebGL2RenderingContext, type: GLenum, source: string): WebGLShader {
	const shader = gl.createShader(type);
	if (!shader) throw new Error("Couldn't create a WebGL shader.");
	gl.shaderSource(shader, source);
	gl.compileShader(shader);
	if (gl.getShaderParameter(shader, gl.COMPILE_STATUS)) return shader;
	const log = gl.getShaderInfoLog(shader) ?? "";
	gl.deleteShader(shader);
	throw new ProgramError(glslDiagnostics(log), source);
}
