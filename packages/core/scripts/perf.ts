import { readFileSync } from "node:fs";
import { join } from "node:path";

import { freeFrameProgram, GraphModel, type GraphProject, type RenderPlan } from "../src/index";

type Node = GraphProject["definitions"][string]["nodes"][number];
type Doc = { nodes: readonly Node[]; edges: readonly { source: string; target: string }[] };
type Connection = { source: string; sourceHandle: string; target: string; targetHandle: string };

const RUNS = 30;
const WARMUP = 3;

function stats(samples: number[]): [number, number] {
	const sorted = samples.toSorted((a, b) => a - b);
	const at = (q: number) => Number((sorted[Math.floor(sorted.length * q)] ?? 0).toFixed(2));
	return [at(0.5), at(0.95)];
}

function time(run: () => void, reset?: () => void): [number, number] {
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

/** What the editor does after an edit, as `Editor.svelte` and `graph-view.svelte.ts` do. */
class Editor {
	private hash = "";
	private shown: { plan: RenderPlan; hash: string } | undefined;

	constructor(private readonly model: GraphModel) {}

	recompute() {
		const { model } = this;
		const doc = model.activeDocument;
		model.zoneAnalysis(doc);
		model.frameAnalysis(doc);
		model.unavailableLinks(doc, model.path);
		const uniformScopes = model.editableScopes();
		const hash = `${uniformScopes.join(",")}|${model.reachableShaderHash()}`;
		if (hash === this.hash) return;
		this.hash = hash;
		if (this.shown?.hash === model.planShaderHash({ uniformScopes })) {
			model.planUniformChanges({ uniformScopes });
			return;
		}
		const plan = model.renderPlan({ uniformScopes });
		if (this.shown) freeFrameProgram(this.shown.plan.frame);
		this.shown = { plan, hash: model.planShaderHash({ uniformScopes }) };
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
	const valueEdit = time(() => {
		tick++;
		model.apply({
			kind: "setInputValue",
			args: { nodeId: deepest.id, input: "x", value: tick % 2 ? 0.75 : 0.25 },
		});
		editor.recompute();
	});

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
	const connectNew = time(
		() => {
			const link = others[next++ % others.length] ?? connection;
			model.apply({ kind: "connect", args: { connection: link } });
			editor.recompute();
		},
		() => {
			model.apply({ kind: "undo" });
			editor.recompute();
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
	return { load, valueEdit, connect, connectNew, move };
}

const fixtures = join(import.meta.dir, "../../../fixtures/perf");
for (const name of ["demo", "large"]) {
	const project = JSON.parse(
		readFileSync(join(fixtures, `${name}.json`), "utf8"),
	) as GraphProject;
	console.log(name, measure(project));
}
