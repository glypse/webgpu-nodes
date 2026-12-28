import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

import {
	analyse,
	analyseFiles,
	filterMatcher,
	filterNames,
	missingNames,
	parseJunit,
	parseOverrides,
	render,
	type TestTime,
} from "./check-test-times";

const CORE = join(import.meta.dir, "../packages/core");

function at(name: string, start: number, seconds: number): TestTime {
	return { name, start, seconds };
}

/** Fast tests that fill the cores for `length` seconds. */
function filler(count: number, length: number): TestTime[] {
	return Array.from({ length: count }, (_, i) => at(`fast_${String(i)}`, i * 0.1, length));
}

describe("the order of a run", () => {
	const nothing = parseOverrides("");

	test("a long test started late, with no priority, is named with the text to add", () => {
		const tests = [...filler(40, 1), at("tests::slow_one", 30, 8)];
		const [warning] = analyse(tests, nothing, 8);
		expect(warning).toContain("tests::slow_one takes 8.0 s and has no priority");
		expect(warning).toContain("started at 30.0 s");
		expect(warning).toContain('add "| test(slow_one)"');
	});

	test("a long test with a priority is not named", () => {
		const overrides = parseOverrides(`
[[profile.default.overrides]]
filter = "test(slow_one)"
priority = 100
`);
		const tests = [...filler(200, 1), at("tests::slow_one", 0, 6)];
		expect(analyse(tests, overrides, 8)).toEqual([]);
	});

	test("a run that ends waiting for a few tests says how long, whatever their length", () => {
		const tests = [
			...Array.from({ length: 32 }, (_, i) => at(`a_${String(i)}`, Math.floor(i / 8) * 4, 4)),
			at("b_late", 12, 20),
			at("c_late", 16, 4),
		];
		const drain = analyse(tests, nothing, 8).find((warning) => warning.startsWith("over half"));
		expect(drain).toContain("the last 16.0 s of the 32.0 s run");
		expect(drain).toContain("b_late");
		expect(drain).toContain("c_late");
	});

	test("a test that runs alone by design is not waited for", () => {
		const overrides = parseOverrides(`
[[profile.default.overrides]]
filter = "test(alone)"
threads-required = "num-cpus"
`);
		const tests = [...filler(40, 1), at("alone", 41, 30)];
		expect(analyse(tests, overrides, 8).join("\n")).not.toContain("over half");
	});

	test("a test the run ends waiting for is named even when it starts first", () => {
		const tests = [at("tests::huge", 0, 30), ...filler(60, 1)];
		const overrides = parseOverrides(`
[[profile.default.overrides]]
filter = "test(huge)"
priority = 100
`);
		const [warning] = analyse(tests, overrides, 8);
		expect(warning).toContain("tests::huge (30.0 s, started at 0.0 s)");
		expect(warning).toContain("split them");
	});

	test("an ordinary run has nothing to say", () => {
		expect(analyse(filler(40, 1), nothing, 8)).toEqual([]);
	});

	test("warnings are annotations on GitHub Actions", () => {
		expect(render(["x"], false)).toEqual(["WARNING: test times: x"]);
		expect(render(["x"], true)).toEqual([
			"WARNING: test times: x",
			"::warning title=Test times::x",
		]);
	});
});

describe("nextest.toml", () => {
	test("the first override that sets an option decides it", () => {
		const overrides = parseOverrides(`
[[profile.default.overrides]]
filter = "test(=first)"
priority = -100

[[profile.default.overrides]]
filter = "test(first) | test(second)"
priority = 100
`);
		const tests = [at("first", 0, 6), at("second", 0, 6)];
		const named = analyse([...tests, ...filler(40, 0.2)], overrides, 8).join("\n");
		expect(named).not.toContain("first takes");
		expect(named).not.toContain("second takes");
	});

	test("exact names match whole names or a module path's end, the others any part", () => {
		const exact = filterMatcher("test(=a::b)");
		expect(exact("x::a::b")).toBe(true);
		expect(exact("x::a::bc")).toBe(false);
		expect(filterMatcher("test(b)")("x::a::bc")).toBe(true);
	});

	test("a filter of another form is refused", () => {
		expect(() => filterMatcher("package(x)")).toThrow();
		expect(() => filterMatcher("test(a) & test(b)")).toThrow();
	});

	test("JUnit testcases give starts from the first one", () => {
		const xml = `<testsuite><testcase name="a" classname="c" timestamp="2026-01-01T00:00:00.000+00:00" time="2.5"/>
<testcase name="b::c" classname="c" timestamp="2026-01-01T00:00:03.000+00:00" time="1"/></testsuite>`;
		expect(parseJunit(xml)).toEqual([at("a", 0, 2.5), at("b::c", 3, 1)]);
	});

	test("every name in the filters is a test of a crate", () => {
		const toml = readFileSync(join(CORE, ".config/nextest.toml"), "utf8");
		const sources = rustSources(join(CORE, "crates"));
		const missing = missingNames(filterNames(toml), sources);
		if (missing.length > 0) {
			throw new Error(
				`packages/core/.config/nextest.toml names tests no crate has (renamed or removed?): ${missing.join(", ")}`,
			);
		}
	});

	test("a name no crate has is found", () => {
		const names = filterNames(`
[[profile.default.overrides]]
filter = "test(renamed_away) | test(=suite::kept)"
priority = 100
`);
		expect(names).toEqual(["renamed_away", "suite::kept"]);
		expect(missingNames(names, ["#[test]\nfn kept() {}"])).toEqual(["renamed_away"]);
	});
});

function rustSources(dir: string): string[] {
	return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
		const path = join(dir, entry.name);
		if (entry.isDirectory()) return entry.name === "target" ? [] : rustSources(path);
		return entry.name.endsWith(".rs") ? [readFileSync(path, "utf8")] : [];
	});
}

describe("UI test files", () => {
	test("a file over the sum divided by the files run at once is named", () => {
		const files = [
			{ name: "editor", seconds: 100 },
			...["a", "b", "c", "d", "e", "f"].map((name) => ({ name, seconds: 20 })),
		];
		const [warning, ...rest] = analyseFiles(files, 3);
		expect(rest).toEqual([]);
		expect(warning).toContain("editor takes 100.0 s, more than its share of 73.3 s");
	});

	test("files of about equal times have nothing to say", () => {
		const files = ["a", "b", "c", "d"].map((name) => ({ name, seconds: 30 }));
		expect(analyseFiles(files, 3)).toEqual([]);
	});
});
