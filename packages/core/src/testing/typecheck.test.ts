import { expect, test } from "bun:test";

import { parseDiagnostics } from "./typecheck";

test("every diagnostic is read from tsc output with CRLF line endings, with its details", () => {
	const dir = "/work/check";
	const output = [
		"/work/check/a.ts(1,7): error TS2322: Type 'string' is not assignable to type 'number'.",
		"  Type 'string' is not assignable to type 'number'.",
		"/work/check/b.ts(2,1): error TS1005: ';' expected.",
		"",
	].join("\r\n");

	expect(parseDiagnostics(output, dir)).toEqual([
		{
			file: "a.ts",
			message:
				"1:7 TS2322 Type 'string' is not assignable to type 'number'.\n  Type 'string' is not assignable to type 'number'.",
		},
		{ file: "b.ts", message: "2:1 TS1005 ';' expected." },
	]);
});
