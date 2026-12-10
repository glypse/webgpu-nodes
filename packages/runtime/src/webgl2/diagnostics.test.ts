import { describe, expect, it } from "bun:test";

import { glslDiagnostics } from "./diagnostics";

describe("glslDiagnostics", () => {
	it("reads ANGLE's error lines, ignoring warnings", () => {
		const log = [
			"WARNING: 0:3: 'x' : unused",
			"ERROR: 0:12: 'color' : undeclared identifier",
			"ERROR: 0:20: '+' : wrong operand types",
			"",
		].join("\n");
		expect(glslDiagnostics(log)).toEqual([
			{ message: "'color' : undeclared identifier", line: 12 },
			{ message: "'+' : wrong operand types", line: 20 },
		]);
	});

	it("reads Mesa's errors with their columns", () => {
		expect(glslDiagnostics("0:7(10): error: `y' undeclared\n")).toEqual([
			{ message: "`y' undeclared", line: 7, column: 10 },
		]);
	});

	it("returns a log with no error lines whole", () => {
		expect(glslDiagnostics("  link failed: no main  \n")).toEqual([
			{ message: "link failed: no main" },
		]);
	});

	it("returns nothing for an empty log", () => {
		expect(glslDiagnostics("")).toEqual([]);
	});
});
