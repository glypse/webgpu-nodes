import { readFileSync } from "node:fs";
import { join } from "node:path";

import {
	coreMemory,
	freeFrameProgram,
	GraphModel,
	type GraphProject,
	type RenderPlan,
} from "../src/index";

type Node = GraphProject["definitions"][string]["nodes"][number];
type Doc = { nodes: readonly Node[]; edges: readonly { source: string; target: string }[] };
type Connection = { source: string; sourceHandle: string; target: string; targetHandle: string };

const RUNS = 30;
const WARMUP = 3;

/** The median, with the first and third quartiles: `[median, q1, q3]`. */
function stats(samples: number[]): [number, number, number] {
	const sorted = samples.toSorted((a, b) => a - b);
	const at = (q: number) => Number((sorted[Math.floor(sorted.length * q)] ?? 0).toFixed(2));
	return [at(0.5), at(0.25), at(0.75)];
}

function time(run: () => void, reset?: () => void): [number, number, number] {
	const samples: number[] = [];
	for (let i = 0; i < RUNS + WARMUP; i++) {
		const start = performance.now();
		run();
		const elapsed = performance.now() - start;
		if (i >= WARMUP) samples.push(elapsed);
		reset?.();
	}
	return stats(samples);
}

/**
 * What the editor does after an edit: the preview's plan and audio, and the graph area's
 * analyses of its nodes and links.
 * With `laps`, each step's time is added to it under the step's name.
 */
class Editor {
	private hash = "";
	private analysis = -1;
	private shown: { plan: RenderPlan; hash: string } | undefined;

	constructor(
		private readonly model: GraphModel,
		private readonly laps?: Map<string, number>,
	) {}

	private lap<T>(name: string, step: () => T): T {
		if (!this.laps) return step();
		const start = performance.now();
		const result = step();
		this.laps.set(name, (this.laps.get(name) ?? 0) + performance.now() - start);
		return result;
	}

	/** What every node and link of the graph area reads again after the analyses' revision moves. */
	private analyses() {
		const { model } = this;
		const doc = model.activeDocument;
		const link = (edge: (typeof doc.edges)[number]) => ({
			id: edge.id,
			source: edge.source,
			sourceHandle: edge.sourceHandle,
			target: edge.target,
			targetHandle: edge.targetHandle,
		});
		this.lap("passLinks", () => {
			const passes = model.passAnalysis();
			for (const edge of doc.edges) passes.link(model.path, link(edge));
		});
		this.lap("frameValueAnalysis", () => {
			const frames = model.frameValueAnalysis();
			for (const edge of doc.edges) frames.link(model.path, link(edge));
		});
		this.lap("hiddenInputs", () => {
			for (const node of doc.nodes) model.hiddenInputs(node.id, model.path);
		});
		// A project with no audio and no microphone has nothing more to do.
		this.lap("audio", () => (model.usesMicrophone() ? model.getProjectJson() : ""));
	}

	recompute() {
		const { model } = this;
		const doc = model.activeDocument;
		if (model.analysisRevision !== this.analysis) {
			this.analysis = model.analysisRevision;
			this.analyses();
		}
		this.lap("zoneAnalysis", () => model.zoneAnalysis(doc));
		this.lap("frameAnalysis", () => model.frameAnalysis(doc));
		this.lap("unavailableLinks", () => model.unavailableLinks(doc, model.path));
		const uniformScopes = this.lap("editableScopes", () => model.editableScopes());
		const hash = this.lap(
			"reachableShaderHash",
			() => `${uniformScopes.join(",")}|${model.reachableShaderHash()}`,
		);
		if (hash === this.hash) return;
		this.hash = hash;
		if (
			this.lap("planShaderHash", () => model.planShaderHash({ uniformScopes })) ===
			this.shown?.hash
		) {
			this.lap("planUniformChanges", () => model.planUniformChanges({ uniformScopes }));
			return;
		}
		const plan = this.lap("renderPlan", () => model.renderPlan({ uniformScopes }));
		// The editor is idle between edits: the plan the core let go of is dropped then, not timed.
		model.releaseRetiredPlan();
		const previous = this.shown;
		if (previous)
			this.lap("freeFrameProgram", () => {
				freeFrameProgram(previous.plan.frame);
				previous.plan.player.free();
			});
		this.shown = {
			plan,
			hash: this.lap("planShaderHash (after plan)", () =>
				model.planShaderHash({ uniformScopes }),
			),
		};
	}
}

/**
 * The longest path from each node to one with no links out, walked from the
 * sinks up so the large scene's long chains need no recursion.
 */
function heights(doc: Doc): Map<string, number> {
	const incoming = new Map<string, string[]>();
	const outDegree = new Map<string, number>(doc.nodes.map((n) => [n.id, 0]));
	for (const e of doc.edges) {
		incoming.set(e.target, [...(incoming.get(e.target) ?? []), e.source]);
		outDegree.set(e.source, (outDegree.get(e.source) ?? 0) + 1);
	}
	const height = new Map<string, number>();
	const ready = [...outDegree].filter(([, d]) => d === 0).map(([id]) => id);
	for (const id of ready) height.set(id, 0);
	while (ready.length > 0) {
		const id = ready.pop() ?? "";
		for (const source of incoming.get(id) ?? []) {
			height.set(source, Math.max(height.get(source) ?? 0, (height.get(id) ?? 0) + 1));
			const left = (outDegree.get(source) ?? 1) - 1;
			outDegree.set(source, left);
			if (left === 0) ready.push(source);
		}
	}
	return height;
}

const OUTPUT_HANDLE: Record<string, string> = {
	declare: "value",
	add: "result",
	mul: "result",
	sin: "result",
	uv: "uv",
};

/** Valid new links from nodes far upstream into the operands of nodes near the output, each into another node. */
function findConnections(
	model: GraphModel,
	doc: Doc,
	height: Map<string, number>,
	count: number,
): Connection[] {
	const by = (sign: number) => (a: Node, b: Node) =>
		sign * ((height.get(a.id) ?? 0) - (height.get(b.id) ?? 0));
	const sources = doc.nodes
		.filter((n) => n.type in OUTPUT_HANDLE)
		.toSorted(by(-1))
		.slice(0, 200);
	const targets = doc.nodes
		.filter((n) => n.type === "add" || n.type === "mul")
		.toSorted(by(1))
		.slice(0, 200);
	const link = (source: Node, target: Node) => ({
		source: source.id,
		sourceHandle: OUTPUT_HANDLE[source.type] ?? "",
		target: target.id,
		targetHandle: "operands",
	});
	const valid = (source: Node, target: Node) =>
		source.id !== target.id && model.isValidConnection(link(source, target));
	const found: Connection[] = [];
	// The first: the farthest source's link into the nearest target that takes it.
	first: for (const source of sources)
		for (const target of targets)
			if (valid(source, target)) {
				found.push(link(source, target));
				break first;
			}
	// Then one into each other target, from the farthest source it takes.
	for (const target of targets) {
		if (found.length === count) break;
		if (found.some((f) => f.target === target.id)) continue;
		const source = sources.find((s) => valid(s, target));
		if (source) found.push(link(source, target));
	}
	if (found.length === 0) throw new Error("no valid connection to try");
	return found;
}

/**
 * Times an edit and its reset over the timed runs. Each step the editor's
 * recompute reports in `laps` is summarised too, with how many runs reached it.
 */
function timeNodeEdit(laps: Map<string, number>, edit: () => void, reset: () => void) {
	const total: number[] = [];
	const steps = new Map<string, number[]>();
	for (let i = 0; i < RUNS + WARMUP; i++) {
		laps.clear();
		const start = performance.now();
		edit();
		const elapsed = performance.now() - start;
		if (i >= WARMUP) {
			total.push(elapsed);
			for (const [name, ms] of laps) steps.set(name, [...(steps.get(name) ?? []), ms]);
		}
		reset();
	}
	return {
		total: stats(total),
		steps: Object.fromEntries(
			[...steps].map(([name, samples]) => [
				name,
				[...stats(samples), `${String(samples.length)}/${String(RUNS)}`],
			]),
		),
	};
}

/**
 * Adding, then removing, a `sin` node no link touches: the edit can't change
 * the shader, so the recompute should stop at the shader hash.
 */
function measureNodeEdits(project: GraphProject) {
	const model = new GraphModel(project);
	const laps = new Map<string, number>();
	const editor = new Editor(model, laps);
	editor.recompute();
	type Command = Parameters<GraphModel["apply"]>[0];
	const timedApply = (command: Command) => {
		const start = performance.now();
		const result = model.apply(command);
		laps.set("apply", (laps.get("apply") ?? 0) + performance.now() - start);
		return result;
	};
	const undo = () => {
		model.apply({ kind: "undo" });
		editor.recompute();
	};

	const addNode = timeNodeEdit(
		laps,
		() => {
			timedApply({ kind: "addNode", args: { nodeType: "sin", position: { x: 0, y: 0 } } });
			editor.recompute();
		},
		undo,
	);

	const created = model.apply({
		kind: "addNode",
		args: { nodeType: "sin", position: { x: 0, y: 0 } },
	}) as string;
	editor.recompute();
	const removeNode = timeNodeEdit(
		laps,
		() => {
			timedApply({ kind: "deleteNodes", args: { nodeIds: [created] } });
			editor.recompute();
		},
		undo,
	);
	model.dispose();
	return { addNode, removeNode };
}

/**
 * New links one after another, each undone, as in a long session: the time of the first,
 * the 24th and the 200th (each the median of the five up to it), and the core's memory,
 * which must all stay level.
 */
function measureSession(project: GraphProject) {
	const model = new GraphModel(project);
	const editor = new Editor(model);
	editor.recompute();
	const links = findConnections(model, model.root, heights(model.root), 12);
	const samples: number[] = [];
	const marks: Record<string, { ms: number; wasmMB: number }> = {};
	for (let i = 1; i <= 200; i++) {
		const connection = links[i % links.length];
		if (!connection) break;
		const start = performance.now();
		model.apply({ kind: "connect", args: { connection } });
		editor.recompute();
		samples.push(performance.now() - start);
		model.apply({ kind: "undo" });
		editor.recompute();
		if (i === 1 || i === 24 || i === 200)
			marks[`link ${String(i)}`] = {
				ms: stats(samples.slice(-5))[0],
				wasmMB: Math.round(coreMemory().buffer.byteLength / 1e6),
			};
	}
	model.dispose();
	return marks;
}

/** The medians and quartiles of each timed step, from each edit's laps. */
function summarise(totals: number[], steps: Map<string, number[]>) {
	return {
		total: stats(totals),
		steps: Object.fromEntries(
			[...steps].map(([name, samples]) => [
				name,
				[...stats(samples), `${String(samples.length)}/${String(totals.length)}`],
			]),
		),
	};
}

/**
 * What a person does: 30 new links one after another, none undone; then 30 new nodes, each
 * linked in and out. Each edit is timed with the editor's recompute, step by step.
 */
function measureSequences(project: GraphProject) {
	const model = new GraphModel(project);
	const laps = new Map<string, number>();
	const editor = new Editor(model, laps);
	editor.recompute();
	const root = model.root;
	const candidates = findConnections(model, root, heights(root), 60);
	const timed = (totals: number[], steps: Map<string, number[]>, edit: () => void) => {
		laps.clear();
		const start = performance.now();
		edit();
		editor.recompute();
		totals.push(performance.now() - start);
		for (const [name, ms] of laps) steps.set(name, [...(steps.get(name) ?? []), ms]);
	};
	const timedApply = (command: Parameters<GraphModel["apply"]>[0]) => {
		const start = performance.now();
		const result = model.apply(command);
		laps.set("apply", (laps.get("apply") ?? 0) + performance.now() - start);
		return result;
	};

	const linkTotals: number[] = [];
	const linkSteps = new Map<string, number[]>();
	for (const connection of candidates) {
		if (linkTotals.length === 30) break;
		if (!model.isValidConnection(connection)) continue;
		timed(linkTotals, linkSteps, () => timedApply({ kind: "connect", args: { connection } }));
	}

	const sources = root.nodes.filter((n) => n.type === "declare");
	const part = () => ({ totals: [] as number[], steps: new Map<string, number[]>() });
	const added = part();
	const linkedIn = part();
	const linkedOut = part();
	for (let i = 0; i < 30; i++) {
		const source = sources[i % sources.length];
		const target = candidates[i % candidates.length]?.target;
		if (!source || !target) break;
		let node = "";
		timed(added.totals, added.steps, () => {
			node = timedApply({
				kind: "addNode",
				args: { nodeType: "sin", position: { x: 0, y: 0 } },
			}) as string;
		});
		const into = { source: source.id, sourceHandle: "value", target: node, targetHandle: "e" };
		timed(linkedIn.totals, linkedIn.steps, () =>
			timedApply({ kind: "connect", args: { connection: into } }),
		);
		const out = { source: node, sourceHandle: "result", target, targetHandle: "operands" };
		if (model.isValidConnection(out))
			timed(linkedOut.totals, linkedOut.steps, () =>
				timedApply({ kind: "connect", args: { connection: out } }),
			);
	}
	model.dispose();
	return {
		links: summarise(linkTotals, linkSteps),
		nodeAdded: summarise(added.totals, added.steps),
		nodeLinkedIn: summarise(linkedIn.totals, linkedIn.steps),
		nodeLinkedOut: summarise(linkedOut.totals, linkedOut.steps),
	};
}

function measure(project: GraphProject) {
	const load = time(() => {
		new GraphModel(project).dispose();
	});

	const model = new GraphModel(project);
	const editor = new Editor(model);
	editor.recompute();
	const root = model.root;
	const height = heights(root);

	const declares = root.nodes.filter((n) => n.type === "declare");
	const deepest = declares.reduce((best, n) =>
		(height.get(n.id) ?? 0) > (height.get(best.id) ?? 0) ? n : best,
	);
	let tick = 0;
	const steps = new Map<string, number>();
	const profiled = new Editor(model, steps);
	const slide = () => {
		tick++;
		const start = performance.now();
		model.apply({
			kind: "setInputValue",
			args: { nodeId: deepest.id, input: "x", value: tick % 2 ? 0.75 : 0.25 },
		});
		steps.set("apply", (steps.get("apply") ?? 0) + performance.now() - start);
	};
	const valueEdit = time(() => {
		slide();
		editor.recompute();
	});
	profiled.recompute();
	steps.clear();
	for (let i = 0; i < RUNS; i++) {
		slide();
		profiled.recompute();
	}
	const valueEditSteps = Object.fromEntries(
		[...steps].map(([name, ms]) => [name, Number((ms / RUNS).toFixed(3))]),
	);

	// The same link made and undone each run: plans kept for undo answer the redo.
	const [connection, ...others] = findConnections(model, root, height, 12);
	if (!connection) throw new Error("no valid connection to try");
	const connect = time(
		() => {
			model.apply({ kind: "connect", args: { connection } });
			editor.recompute();
		},
		() => {
			model.apply({ kind: "undo" });
			editor.recompute();
		},
	);

	// A link not made in the runs just before, so no kept plan answers it.
	let next = 0;
	const connectLaps = new Map<string, number>();
	const connectEditor = new Editor(model, connectLaps);
	connectEditor.recompute();
	const connectNew = timeNodeEdit(
		connectLaps,
		() => {
			const link = others[next++ % others.length] ?? connection;
			const start = performance.now();
			model.apply({ kind: "connect", args: { connection: link } });
			connectLaps.set("apply", performance.now() - start);
			connectEditor.recompute();
		},
		() => {
			model.apply({ kind: "undo" });
			connectEditor.recompute();
		},
	);

	const moved = root.nodes.filter((n) => ["add", "mul", "sin"].includes(n.type)).slice(0, 10);
	const from = Object.fromEntries(moved.map((n) => [n.id, n.position]));
	const move = time(() => {
		tick++;
		model.apply({
			kind: "moveNodes",
			args: { from, offset: { x: tick % 2 ? 10 : -10, y: 0 } },
		});
		editor.recompute();
	});
	model.dispose();
	return {
		load,
		valueEdit,
		valueEditSteps,
		connect,
		connectNew,
		move,
		session: measureSession(project),
		sequences: measureSequences(project),
		...measureNodeEdits(project),
	};
}

const fixtures = join(import.meta.dir, "../../../fixtures/perf");
for (const name of ["demo", "large"]) {
	const project = JSON.parse(
		readFileSync(join(fixtures, `${name}.json`), "utf8"),
	) as GraphProject;
	console.dir({ [name]: measure(project) }, { depth: null });
}
