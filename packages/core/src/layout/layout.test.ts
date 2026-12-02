import { describe, expect, it } from "bun:test";

import { type Box, frameRects, LAYOUT_FRAME } from "../frames";
import type { GraphNode } from "../graph/document";
import { GraphModel } from "../graph/model";
import { managerFor, rootProject } from "../testing/graph";
import { pairedOutputId } from "../zones";
import { estimateFrameHeader, type NodeGeometry } from "./layout";

/** A model whose front end measures each node as `measure` says. */
class MeasuredModel extends GraphModel {
	constructor(
		project: ConstructorParameters<typeof GraphModel>[0],
		private readonly measure: (node: GraphNode) => NodeGeometry | undefined,
	) {
		super(project);
	}

	protected override measuredGeometry(): Promise<
		((node: GraphNode) => NodeGeometry | undefined) | undefined
	> {
		return Promise.resolve(this.measure);
	}
}

describe("GraphModel layout", () => {
	it("lays a chain out left to right, keeping its top-left corner", async () => {
		const graph = managerFor(
			[
				{ id: "t", type: "time" },
				{ id: "a", type: "sin" },
				{ id: "b", type: "sin" },
			],
			[
				["t", "seconds", "a", "e"],
				["a", "result", "b", "e"],
				["b", "result", "out", "color"],
			],
		);
		expect(await graph.layoutDocument()).toBe(true);
		const x = (id: string) => graph.root.nodesById.get(id)?.position.x ?? NaN;
		expect(x("t")).toBeLessThan(x("a"));
		expect(x("a")).toBeLessThan(x("b"));
		expect(x("b")).toBeLessThan(x("out"));
		const xs = graph.root.nodes.map((n) => n.position.x);
		const ys = graph.root.nodes.map((n) => n.position.y);
		expect(Math.min(...xs)).toBe(0);
		expect(Math.min(...ys)).toBe(0);
	});

	it("uses the front end's node sizes", async () => {
		const geometry = (width: number) => ({
			width,
			height: 50,
			inputs: new Map([["e", 25]]),
			outputs: new Map([["result", 25]]),
		});
		const graph = new MeasuredModel(
			rootProject(
				[
					{ id: "a", type: "sin" },
					{ id: "b", type: "sin" },
				],
				[["a", "result", "b", "e"]],
			),
			(node) => geometry(node.id === "a" ? 500 : 100),
		);
		await graph.layoutDocument(undefined, {
			nodeIds: ["a", "b"],
			spacing: { betweenLayers: 10 },
		});
		const a = graph.root.nodesById.get("a")?.position.x ?? NaN;
		const b = graph.root.nodesById.get("b")?.position.x ?? NaN;
		expect(b - a).toBe(510);
	});

	it("moves only the given nodes", async () => {
		const graph = managerFor(
			[
				{ id: "a", type: "sin" },
				{ id: "b", type: "sin" },
			],
			[["a", "result", "b", "e"]],
		);
		const out = graph.root.nodesById.get("out");
		await graph.layoutDocument(undefined, { nodeIds: ["a", "b"] });
		expect(graph.root.nodesById.get("out")).toBe(out);
	});

	it("keeps a zone's nodes between its boundaries", async () => {
		const graph = managerFor(
			[
				{ id: "t", type: "time" },
				{ id: "body", type: "sin" },
			],
			[],
		);
		const zoneId = graph.createRepeatZone({ x: 0, y: 0 });
		const input = graph.root.nodesById.get(zoneId ?? "");
		const outputId = input && pairedOutputId(input);
		if (!zoneId || !outputId) throw new Error("zone not created");
		const item = graph.getZoneItems(zoneId)[0]?.id ?? "";
		graph.connect({ source: zoneId, sourceHandle: item, target: "body", targetHandle: "e" });
		graph.connect({
			source: "body",
			sourceHandle: "result",
			target: outputId,
			targetHandle: item,
		});
		graph.connect({ source: "t", sourceHandle: "seconds", target: zoneId, targetHandle: item });
		expect(graph.activeZones.nodeZone.get("body")).toBe(zoneId);

		await graph.layoutDocument();
		const x = (id: string) => graph.root.nodesById.get(id)?.position.x ?? NaN;
		expect(x("t")).toBeLessThan(x(zoneId));
		expect(x(zoneId)).toBeLessThan(x("body"));
		expect(x("body")).toBeLessThan(x(outputId));
	});

	it("splits each output linked to several inputs at a reroute, once", async () => {
		const graph = managerFor(
			[
				{ id: "t", type: "time" },
				{ id: "a", type: "sin" },
				{ id: "b", type: "cos" },
				{ id: "c", type: "add" },
			],
			[
				["t", "seconds", "a", "e"],
				["t", "seconds", "b", "e"],
				["a", "result", "c", "operands"],
				["b", "result", "c", "operands"],
				["c", "result", "out", "color"],
			],
		);
		await graph.layoutDocument();
		const fromTime = graph.root.edgesBySource.get("t") ?? [];
		expect(fromTime).toHaveLength(1);
		const reroute = fromTime[0]?.target ?? "";
		expect(graph.root.nodesById.get(reroute)?.type).toBe("reroute");
		expect(
			graph.root.edgesBySource
				.get(reroute)
				?.map((e) => e.target)
				.sort(),
		).toEqual(["a", "b"]);
		const count = graph.root.nodes.length;
		await graph.layoutDocument();
		expect(graph.root.nodes).toHaveLength(count);
	});
	it("fits a frame holding part of a zone and a constant feeding it inside the zone", async () => {
		const geometry = (node: GraphNode): NodeGeometry =>
			node.type === LAYOUT_FRAME
				? estimateFrameHeader("Frame", undefined)
				: { width: 200, height: 100, inputs: new Map(), outputs: new Map() };
		const graph = new MeasuredModel(
			rootProject(
				[
					{ id: "t", type: "time" },
					{ id: "k", type: "time" },
					{ id: "body", type: "add" },
					{ id: "after", type: "sin" },
				],
				[["k", "seconds", "body", "operands"]],
			),
			geometry,
		);
		const zoneId = graph.createRepeatZone({ x: 0, y: 0 });
		const input = graph.root.nodesById.get(zoneId ?? "");
		const outputId = input && pairedOutputId(input);
		if (!zoneId || !outputId) throw new Error("zone not created");
		const item = graph.getZoneItems(zoneId)[0]?.id ?? "";
		graph.connect({ source: "t", sourceHandle: "seconds", target: zoneId, targetHandle: item });
		graph.connect({
			source: zoneId,
			sourceHandle: item,
			target: "body",
			targetHandle: "operands",
		});
		graph.connect({
			source: "body",
			sourceHandle: "result",
			target: "after",
			targetHandle: "e",
		});
		graph.connect({
			source: "after",
			sourceHandle: "result",
			target: outputId,
			targetHandle: item,
		});
		const frameId = graph.frameNodes(["body", "k"]) ?? "";

		await graph.layoutDocument();
		const doc = graph.root;
		const box = frameRects(
			doc.nodes,
			graph.frameAnalysis(doc),
			(n) => ({ ...n.position, ...geometry(n) }),
			() => geometry({ id: frameId, type: LAYOUT_FRAME, data: {}, position: { x: 0, y: 0 } }),
		).get(frameId);
		if (!box) throw new Error("frame not laid out");
		const overlaps = (a: Box, b: Box) =>
			a.x < b.x + b.width &&
			b.x < a.x + a.width &&
			a.y < b.y + b.height &&
			b.y < a.y + a.height;
		for (const id of ["t", zoneId, "after", outputId]) {
			const node = doc.nodesById.get(id);
			if (!node) throw new Error(`no node ${id}`);
			expect(overlaps(box, { ...node.position, ...geometry(node) })).toBe(false);
		}
	});
});
