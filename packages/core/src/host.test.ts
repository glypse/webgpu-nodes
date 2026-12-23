import { expect, test } from "bun:test";

import { executable, posixPath } from "./host";

test("Windows names an executable with .exe, other platforms with the bare name", () => {
	expect(executable("tree-sitter", "win32")).toBe("tree-sitter.exe");
	expect(executable("tree-sitter", "linux")).toBe("tree-sitter");
	expect(executable("tree-sitter", "darwin")).toBe("tree-sitter");
});

test("backslash paths become POSIX ones, and POSIX paths are unchanged", () => {
	expect(posixPath("packages\\core\\crates\\group-text")).toBe("packages/core/crates/group-text");
	expect(posixPath("C:\\repo\\grammar\\src")).toBe("C:/repo/grammar/src");
	expect(posixPath("packages/core/crates")).toBe("packages/core/crates");
});
