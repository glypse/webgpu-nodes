import type { ProgramDiagnostic } from "../backend";

/**
 * The errors in a GLSL compile or link log. ANGLE writes `ERROR: 0:LINE: message`,
 * Mesa `0:LINE(COLUMN): error: message`; a log with neither is returned whole.
 */
export function glslDiagnostics(log: string): ProgramDiagnostic[] {
	const found: ProgramDiagnostic[] = [];
	for (const raw of log.split("\n")) {
		const line = raw.trim();
		const angle = /^ERROR: \d+:(\d+): (.*)$/.exec(line);
		if (angle?.[1] !== undefined && angle[2] !== undefined) {
			found.push({ message: angle[2], line: Number(angle[1]) });
			continue;
		}
		const mesa = /^\d+:(\d+)(?:\((\d+)\))?: error(?: [^:]*)?: (.*)$/.exec(line);
		if (mesa?.[1] !== undefined && mesa[3] !== undefined) {
			found.push({
				message: mesa[3],
				line: Number(mesa[1]),
				...(mesa[2] === undefined ? {} : { column: Number(mesa[2]) }),
			});
		}
	}
	if (found.length === 0 && log.trim() !== "") return [{ message: log.trim() }];
	return found;
}
