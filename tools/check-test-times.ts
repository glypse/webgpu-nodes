/**
 * Runs after `cargo nextest` in a crate's `test-rust` target and warns when the run's order cost
 * time: a long test that doesn't start first, a run that ended waiting for a few tests, or one
 * test that is a third of the run. The warnings never fail a run: machines differ in speed.
 *
 * Usage for UI test files, from `apps/web`: `bun ../../tools/check-test-times.ts time <file> <command>`
 * runs a command and writes its length to `<file>`; `ui <folder> <parallel> <names>` warns about a
 * file that takes more than its share of the files named in `<folder>`.
 *
 * Usage, from `packages/core`: `bun ../../tools/check-test-times.ts cargo nextest run ...`. It runs
 * the command, exits with its code, and then reads nextest's JUnit report (`.config/nextest.toml`)
 * and the files that suites with an order of their own write to `.nx/test-times`.
 */
import { execFileSync } from "node:child_process";
import {
	existsSync,
	mkdirSync,
	readdirSync,
	readFileSync,
	rmSync,
	statSync,
	writeFileSync,
} from "node:fs";
import { availableParallelism } from "node:os";
import { dirname, join, resolve } from "node:path";

/**
 * A test this long, and this share of its run, starts first, by a `priority` in nextest.toml. The
 * share keeps a busy machine, where everything takes longer, from naming tests that cost nothing.
 */
export const LONG_TEST_SECONDS = 5;
export const LONG_TEST_SHARE = 0.1;
/** A run that ends waiting this long, and this share of its length, for what is left, warns. */
export const MIN_WAIT_SECONDS = 10;
export const MIN_WAIT_SHARE = 0.05;
/** One test this long and over this share of the run can't be helped by order. */
export const MIN_SINGLE_SECONDS = 15;
export const MAX_SINGLE_SHARE = 1 / 3;

export type TestTime = {
	name: string;
	/** Seconds from the start of the run. */
	start: number;
	seconds: number;
};

export type Override = {
	/** The names it matches: exact (`test(=x)`) or as part of a name (`test(x)`). */
	matches: (name: string) => boolean;
	priority?: number;
	/** `num-cpus`, or the threads the test holds. */
	threadsRequired?: number | "num-cpus";
};

const TEST_FILTER = /test\((=?)([^()]+)\)/g;

function unescapeXml(text: string): string {
	return text
		.replaceAll("&lt;", "<")
		.replaceAll("&gt;", ">")
		.replaceAll("&quot;", '"')
		.replaceAll("&apos;", "'")
		.replaceAll("&amp;", "&");
}

function attributes(tag: string): Record<string, string> {
	const found: Record<string, string> = {};
	for (const [, key, value] of tag.matchAll(/([\w:-]+)="([^"]*)"/g)) {
		if (key !== undefined && value !== undefined) found[key] = unescapeXml(value);
	}
	return found;
}

/** The tests of a JUnit report, with their start from the first one's and their length. */
export function parseJunit(xml: string): TestTime[] {
	const raw: { name: string; at: number; seconds: number }[] = [];
	for (const [tag] of xml.matchAll(/<testcase\b[^>]*>/g)) {
		const { name, timestamp, time } = attributes(tag);
		const at = Date.parse(timestamp ?? "");
		if (name === undefined || Number.isNaN(at) || time === undefined) continue;
		raw.push({ name, at, seconds: Number(time) });
	}
	const first = Math.min(...raw.map(({ at }) => at));
	return raw.map(({ name, at, seconds }) => ({ name, start: (at - first) / 1000, seconds }));
}

/** The filter's names, as matchers; a form this doesn't know is an error, never a silent miss. */
export function filterMatcher(filter: string): (name: string) => boolean {
	const tests = [...filter.matchAll(TEST_FILTER)].map(([, exact, text]) => ({
		exact: exact === "=",
		text: text ?? "",
	}));
	const rest = filter.replaceAll(TEST_FILTER, "").replaceAll("|", "").trim();
	if (tests.length === 0 || rest !== "") {
		throw new Error(
			`the filter ${JSON.stringify(filter)} isn't \`test(name)\` forms joined by |`,
		);
	}
	return (name) =>
		tests.some(({ exact, text }) =>
			exact ? name === text || name.endsWith(`::${text}`) : name.includes(text),
		);
}

/** Every filter name of nextest.toml's overrides: `test(=x)` or `test(x)`. */
export function filterNames(toml: string): string[] {
	const names: string[] = [];
	for (const entry of overrideEntries(toml)) {
		for (const [, , text] of entry.filter.matchAll(TEST_FILTER)) {
			if (text !== undefined) names.push(text);
		}
	}
	return names;
}

type Entry = { filter: string; priority?: number; "threads-required"?: number | string };

function overrideEntries(toml: string): Entry[] {
	const parsed = Bun.TOML.parse(toml) as {
		profile?: { default?: { overrides?: Entry[] } };
	};
	return parsed.profile?.default?.overrides ?? [];
}

export function parseOverrides(toml: string): Override[] {
	return overrideEntries(toml).map((entry) => {
		const required = entry["threads-required"];
		return {
			matches: filterMatcher(entry.filter),
			...(entry.priority !== undefined ? { priority: entry.priority } : {}),
			...(required === "num-cpus" || typeof required === "number"
				? { threadsRequired: required }
				: {}),
		};
	});
}

/** The first matching override that sets the option decides it, as nextest does. */
function priorityOf(name: string, overrides: readonly Override[]): number | undefined {
	return overrides.find((o) => o.priority !== undefined && o.matches(name))?.priority;
}

/** A test that holds threads of its own is a suite that spreads over them: its length is by design. */
function holdsThreads(name: string, overrides: readonly Override[]): boolean {
	return overrides.some((o) => o.threadsRequired !== undefined && o.matches(name));
}

function runsAlone(name: string, overrides: readonly Override[]): boolean {
	return (
		overrides.find((o) => o.threadsRequired !== undefined && o.matches(name))
			?.threadsRequired === "num-cpus"
	);
}

function show(seconds: number): string {
	return `${seconds.toFixed(1)} s`;
}

/** What to add to nextest.toml for a test: its exact name, and where. */
function priorityAdvice(name: string): string {
	const short = name.split("::").pop() ?? name;
	return (
		`add "| test(${short})" to the filter of the last [[profile.default.overrides]] with ` +
		`priority = 100 in packages/core/.config/nextest.toml`
	);
}

/** When, for the rest of the run, fewer than half of `threads` tests were left running. */
function idleFrom(tests: readonly TestTime[], threads: number): number {
	const ends = tests.map((test) => test.start + test.seconds).sort((a, b) => b - a);
	const lastStart = Math.max(...tests.map((test) => test.start));
	return Math.max(lastStart, ends[Math.max(1, Math.floor(threads / 2)) - 1] ?? 0);
}

export function analyse(
	tests: readonly TestTime[],
	overrides: readonly Override[],
	threads: number,
): string[] {
	if (tests.length === 0) return [];
	const end = (test: TestTime) => test.start + test.seconds;
	const runLength = Math.max(...tests.map(end));
	const warnings: string[] = [];
	const byEnd = [...tests].sort((a, b) => end(b) - end(a));
	const lastEnd = (without: TestTime) => {
		const other = byEnd.find((test) => test !== without);
		return other === undefined ? 0 : end(other);
	};

	const named = new Set<TestTime>();
	for (const test of tests) {
		if (test.seconds < Math.max(LONG_TEST_SECONDS, LONG_TEST_SHARE * runLength)) continue;
		if (priorityOf(test.name, overrides) !== undefined || runsAlone(test.name, overrides))
			continue;
		named.add(test);
		const waited = Math.max(0, end(test) - lastEnd(test));
		warnings.push(
			`${test.name} takes ${show(test.seconds)} and has no priority: it started at ` +
				`${show(test.start)} and the run waited ${show(waited)} for it with idle cores at ` +
				`the end. To start it first, ${priorityAdvice(test.name)}.`,
		);
	}

	const queued = tests.filter((test) => !runsAlone(test.name, overrides));
	const from = idleFrom(queued, threads);
	const draining = queued.filter((test) => end(test) > from).sort((a, b) => end(b) - end(a));
	const drain = Math.max(0, ...queued.map(end)) - from;
	if (
		draining.some((test) => !named.has(test)) &&
		queued.length > threads &&
		drain > MIN_WAIT_SECONDS &&
		drain > MIN_WAIT_SHARE * runLength
	) {
		const names = draining
			.slice(0, 4)
			.map((test) => `${test.name} (${show(test.seconds)}, started at ${show(test.start)})`);
		warnings.push(
			`over half the cores were idle for the last ${show(drain)} of the ${show(runLength)} run, ` +
				`waiting for ${names.join(", ")}. Start the longest of them first, or split them.`,
		);
	}

	const longest = tests
		.filter((test) => !holdsThreads(test.name, overrides))
		.sort((a, b) => b.seconds - a.seconds)[0];
	if (
		longest !== undefined &&
		longest.seconds >= MIN_SINGLE_SECONDS &&
		longest.seconds > MAX_SINGLE_SHARE * runLength
	) {
		warnings.push(
			`${longest.name} alone takes ${show(longest.seconds)} of the ${show(runLength)} run: ` +
				`its order can't help, only splitting it.`,
		);
	}
	return warnings;
}

export type FileTime = { name: string; seconds: number };

/**
 * Files that run `parallel` at a time end together when none takes more than the sum divided by
 * `parallel`: the longest file bounds the run.
 */
export function analyseFiles(files: readonly FileTime[], parallel: number): string[] {
	const total = files.reduce((sum, { seconds }) => sum + seconds, 0);
	const share = total / parallel;
	return files
		.filter(({ seconds }) => seconds > share)
		.sort((a, b) => b.seconds - a.seconds)
		.map(
			({ name, seconds }) =>
				`${name} takes ${show(seconds)}, more than its share of ${show(share)}: all ` +
				`${String(files.length)} files take ${show(total)}, ${String(parallel)} at a time. The run lasts ` +
				`at least as long as the file does: split it into files of about equal times.`,
		);
}

/** The names of nextest.toml's filters that no `fn name(` of the sources has. */
export function missingNames(names: readonly string[], sources: readonly string[]): string[] {
	return [...new Set(names)].filter((name) => {
		const fn = name.split("::").pop() ?? name;
		return !sources.some((text) => new RegExp(`\\bfn ${fn}\\s*[(<]`).test(text));
	});
}

/** The warnings as printed: GitHub Actions gets annotations as well. */
export function render(warnings: readonly string[], github: boolean): string[] {
	return warnings.flatMap((warning) => [
		`WARNING: test times: ${warning}`,
		...(github ? [`::warning title=Test times::${warning}`] : []),
	]);
}

function targetDirectory(core: string): string {
	const out = execFileSync(
		"cargo",
		["metadata", "--no-deps", "--offline", "--format-version=1"],
		{
			cwd: core,
			encoding: "utf8",
			maxBuffer: 64 * 1024 * 1024,
		},
	);
	return (JSON.parse(out) as { target_directory: string }).target_directory;
}

/** What the suites with an order of their own wrote since the run began; each is removed. */
function suiteWarnings(dir: string, since: number): string[] {
	if (!existsSync(dir)) return [];
	const warnings: string[] = [];
	for (const file of readdirSync(dir)) {
		const path = join(dir, file);
		if (statSync(path).mtimeMs >= since) {
			warnings.push(...readFileSync(path, "utf8").split("\n").filter(Boolean));
		}
		rmSync(path, { force: true });
	}
	return warnings;
}

function main(command: readonly string[]): number {
	const core = resolve(process.cwd());
	// A run that stops before its report would be judged by the one before it.
	for (const path of reports(core)) rmSync(path, { force: true });
	const run = Bun.spawnSync([...command], { stdio: ["inherit", "inherit", "inherit"] });
	const code = run.exitCode ?? 1;
	try {
		report(core);
	} catch (error) {
		// Never hide a run's own result behind the check.
		console.log(`WARNING: test times: not checked: ${String(error)}`);
	}
	return code;
}

/** Where nextest may write its report: in the workspace's own target folder, or CARGO_TARGET_DIR's. */
function reports(core: string): string[] {
	return [join(core, "target"), targetDirectory(core)].map((dir) =>
		join(dir, "nextest/default/junit.xml"),
	);
}

function report(core: string): void {
	const junit = reports(core).find((path) => existsSync(path));
	if (junit === undefined) return;
	const xml = readFileSync(junit, "utf8");
	const tests = parseJunit(xml);
	if (tests.length === 0) return;
	const overrides = parseOverrides(readFileSync(join(core, ".config/nextest.toml"), "utf8"));
	const warnings = analyse(tests, overrides, availableParallelism());
	const runStart = Math.min(
		...[...xml.matchAll(/<testcase\b[^>]*>/g)].map(([tag]) =>
			Date.parse(attributes(tag).timestamp ?? ""),
		),
	);
	warnings.push(...suiteWarnings(resolve(core, "../../.nx/test-times"), runStart - 60_000));
	const lines = render(warnings, process.env.GITHUB_ACTIONS === "true");
	const longest = Math.max(0, ...tests.map(({ seconds }) => seconds));
	console.log(
		lines.length === 0
			? `test times: ${String(tests.length)} tests, none waited for at the end (longest ${show(longest)})`
			: lines.join("\n"),
	);
}

/** Runs `command` and stores how long it took, when it succeeded. */
function timeCommand(file: string, command: readonly string[]): number {
	const started = performance.now();
	const run = Bun.spawnSync([...command], { stdio: ["inherit", "inherit", "inherit"] });
	const code = run.exitCode ?? 1;
	if (code === 0) {
		mkdirSync(dirname(file), { recursive: true });
		writeFileSync(file, JSON.stringify({ seconds: (performance.now() - started) / 1000 }));
	}
	return code;
}

function uiFiles(folder: string, parallel: number, names: readonly string[]): void {
	const files = names.map((name): FileTime => {
		const { seconds } = JSON.parse(readFileSync(join(folder, `${name}.json`), "utf8")) as {
			seconds: number;
		};
		return { name, seconds };
	});
	const lines = render(analyseFiles(files, parallel), process.env.GITHUB_ACTIONS === "true");
	console.log(
		lines.length === 0
			? `test times: ${String(files.length)} UI test files, none over its share`
			: lines.join("\n"),
	);
}

if (import.meta.main) {
	const [mode, ...rest] = process.argv.slice(2);
	if (mode === "time" && rest[0] !== undefined) process.exit(timeCommand(rest[0], rest.slice(1)));
	if (mode === "ui" && rest[0] !== undefined) {
		const parallel = Number(process.env.NX_PARALLEL ?? rest[1] ?? 3);
		uiFiles(rest[0], parallel, rest.slice(2));
	} else {
		process.exit(main(process.argv.slice(2)));
	}
}
