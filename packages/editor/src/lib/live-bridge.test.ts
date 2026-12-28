import { describe, expect, it } from "bun:test";

import type { Command } from "$core";

import { GraphManager } from "./graph-manager.svelte";
import { type AgentSocket, type AgentTransport } from "./host/host";
import { LiveBridge } from "./live-bridge.svelte";

type Sent = Record<string, unknown>;

/** A socket the test drives: it records what the bridge sends and delivers what the server says. */
class FakeSocket implements AgentSocket {
	onopen: (() => void) | null = null;
	onmessage: ((text: string) => void) | null = null;
	onclose: (() => void) | null = null;
	readonly sent: Sent[] = [];
	closed = false;

	send(text: string): void {
		this.sent.push(JSON.parse(text) as Sent);
	}

	close(): void {
		this.closed = true;
	}

	/** The server's message, as its text frame. */
	deliver(message: Record<string, unknown>): void {
		this.onmessage?.(JSON.stringify(message));
	}

	/** The reply to request `id`, once the bridge has sent it. */
	replyTo(id: number): Sent | undefined {
		return this.sent.find((m) => m.id === id);
	}
}

/** A transport that hands out one fake socket per `open`, and records each URL. */
function fakeTransport(): { transport: AgentTransport; sockets: FakeSocket[]; urls: string[] } {
	const sockets: FakeSocket[] = [];
	const urls: string[] = [];
	return {
		sockets,
		urls,
		transport: {
			open(url: string) {
				urls.push(url);
				const socket = new FakeSocket();
				sockets.push(socket);
				return socket;
			},
		},
	};
}

/** Lets queued work and promise chains run. */
async function settle(): Promise<void> {
	for (let i = 0; i < 5; i++) await new Promise<void>((resolve) => setTimeout(resolve, 0));
}

const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);

/** A bridge over a fresh graph and a fake socket, attached with the code K7QM2XP4. */
function attached(changeDelayMs = 1) {
	const graph = new GraphManager();
	const { transport, sockets, urls } = fakeTransport();
	const renders: {
		time: number;
		width: number;
		height: number;
		live: Record<string, number>;
	}[] = [];
	const bridge = new LiveBridge({
		graph,
		transport,
		changeDelayMs,
		render: (time, size, live) => {
			renders.push({ time, ...size, live });
			return Promise.resolve(new Blob([PNG], { type: "image/png" }));
		},
	});
	bridge.pair(47821, "K7QM2XP4");
	const socket = sockets[0];
	if (!socket) throw new Error("no socket was opened");
	socket.onopen?.();
	socket.deliver({ event: "attached", protocol: 1 });
	return { graph, bridge, socket, urls, renders };
}

/** Sends a request to the bridge's socket and returns its id. */
let nextId = 1;
function request(socket: FakeSocket, method: string, params: unknown): number {
	const id = nextId++;
	socket.deliver({ id, method, params });
	return id;
}

function nodeCount(graph: GraphManager): number {
	return graph.root.nodes.length;
}

const ADD_SIN: Command = {
	kind: "addNode",
	args: { nodeType: "sin", position: { x: 0, y: 0 } },
};

describe("LiveBridge pairing", () => {
	it("opens the server's URL and says hello with the code and the project", () => {
		const graph = new GraphManager();
		const { transport, sockets, urls } = fakeTransport();
		const bridge = new LiveBridge({
			graph,
			transport,
			render: () => Promise.reject(new Error()),
		});
		bridge.pair(47821, "K7QM2XP4");
		expect(urls).toEqual(["ws://127.0.0.1:47821"]);
		expect(bridge.status.kind).toBe("connecting");
		sockets[0]?.onopen?.();
		expect(sockets[0]?.sent).toEqual([
			{
				event: "hello",
				protocol: 1,
				app: "editor",
				projectName: "Untitled",
				code: "K7QM2XP4",
			},
		]);
	});

	it("takes the code in any case, with spaces or a dash", () => {
		const graph = new GraphManager();
		const { transport, sockets } = fakeTransport();
		const bridge = new LiveBridge({
			graph,
			transport,
			render: () => Promise.reject(new Error()),
		});
		bridge.pair(47821, " k7qm-2xp4 ");
		sockets[0]?.onopen?.();
		expect(sockets[0]?.sent).toEqual([
			{
				event: "hello",
				protocol: 1,
				app: "editor",
				projectName: "Untitled",
				code: "K7QM2XP4",
			},
		]);
	});

	it("is attached once the server answers attached", () => {
		const { bridge } = attached();
		expect(bridge.status.kind).toBe("attached");
		expect(bridge.attached).toBe(true);
	});

	it("reports a refusal and closes the socket", () => {
		const graph = new GraphManager();
		const { transport, sockets } = fakeTransport();
		const bridge = new LiveBridge({
			graph,
			transport,
			render: () => Promise.reject(new Error()),
		});
		bridge.pair(47821, "ZZZZZZZZ");
		const socket = sockets[0];
		socket?.onopen?.();
		socket?.deliver({ event: "refused", reason: "The pairing code is wrong." });
		expect(bridge.status.kind).toBe("idle");
		expect(bridge.problem).toBe("The editor was refused: The pairing code is wrong.");
		expect(socket?.closed).toBe(true);
	});

	it("checks the port and the code before opening anything", () => {
		const graph = new GraphManager();
		const { transport, urls } = fakeTransport();
		const bridge = new LiveBridge({
			graph,
			transport,
			render: () => Promise.reject(new Error()),
		});
		bridge.pair(70000, "K7QM2XP4");
		expect(bridge.problem).toContain("port");
		bridge.pair(47821, "12345");
		expect(bridge.problem).toContain("eight letters");
		expect(urls).toEqual([]);
		expect(bridge.status.kind).toBe("idle");
	});

	it("doesn't reconnect when the connection is lost", () => {
		const { bridge, socket, urls } = attached();
		socket.onclose?.();
		expect(bridge.status.kind).toBe("idle");
		expect(bridge.problem).toBe("The agent disconnected.");
		expect(urls.length).toBe(1);
	});

	it("says goodbye on disconnect", () => {
		const { bridge, socket } = attached();
		bridge.disconnect();
		expect(socket.sent.at(-1)).toEqual({ event: "closing" });
		expect(socket.closed).toBe(true);
		expect(bridge.status.kind).toBe("idle");
	});
});

describe("LiveBridge requests", () => {
	it("applies a batch as one step, and returns what changed and the project before", async () => {
		const { graph, bridge, socket } = attached();
		const before = nodeCount(graph);
		const id = request(socket, "apply", {
			command: { kind: "batch", args: { ops: [ADD_SIN, ADD_SIN], dryRun: false } },
		});
		await settle();
		const reply = socket.replyTo(id);
		expect(reply).toBeDefined();
		expect(reply).toHaveProperty("result.applied.patch");
		expect(reply).toHaveProperty("result.before");
		expect(nodeCount(graph)).toBe(before + 2);
		expect(bridge.lastRequest?.method).toBe("apply");

		const undo = request(socket, "apply", { command: { kind: "undo" } });
		await settle();
		expect(socket.replyTo(undo)?.result).toEqual({
			moved: true,
			history: graph.historyCounts,
		});
		expect(nodeCount(graph)).toBe(before);
	});

	it("changes nothing for a dry run", async () => {
		const { graph, socket } = attached();
		const before = nodeCount(graph);
		const id = request(socket, "apply", {
			command: { kind: "batch", args: { ops: [ADD_SIN], dryRun: true } },
		});
		await settle();
		expect(socket.replyTo(id)).toHaveProperty("result.applied.patch");
		expect(nodeCount(graph)).toBe(before);
	});

	it("reports a failed batch as the editor's error, and changes nothing", async () => {
		const { graph, socket } = attached();
		const before = nodeCount(graph);
		const id = request(socket, "apply", {
			command: { kind: "batch", args: { ops: [{ kind: "noSuchCommand", args: {} }] } },
		});
		await settle();
		const reply = socket.replyTo(id);
		expect(typeof reply?.error).toBe("string");
		expect(reply).not.toHaveProperty("result");
		expect(nodeCount(graph)).toBe(before);
	});

	it("refuses an apply that is not a batch, undo or redo", async () => {
		const { socket } = attached();
		const id = request(socket, "apply", { command: ADD_SIN });
		await settle();
		expect(String(socket.replyTo(id)?.error)).toContain("batch, undo or redo");
	});

	it("reads the project and fills the diagnostics' withFile from the asset files", async () => {
		const { socket } = attached();
		const json = request(socket, "read", { query: { kind: "getProjectJson" } });
		const diagnostics = request(socket, "read", {
			query: { kind: "diagnostics", args: {} },
		});
		await settle();
		expect(typeof socket.replyTo(json)?.result).toBe("string");
		expect(Array.isArray(socket.replyTo(diagnostics)?.result)).toBe(true);
	});

	it("describes the project to info", async () => {
		const { socket } = attached();
		const id = request(socket, "info", {});
		await settle();
		expect(socket.replyTo(id)?.result).toMatchObject({
			place: "unsaved",
			filesLoaded: [],
		});
	});

	it("renders the frame at the requested size as a base64 PNG", async () => {
		const { socket, renders } = attached();
		const id = request(socket, "render", { time: 0.5, width: 64, height: 32 });
		await settle();
		expect(renders).toEqual([{ time: 0.5, width: 64, height: 32, live: {} }]);
		expect(socket.replyTo(id)?.result).toEqual({
			png: btoa(String.fromCharCode(...PNG)),
		});
	});

	it("draws with the live values the render is given, and refuses ones that aren't numbers", async () => {
		const { socket, renders } = attached();
		const live = { "cursor.x": 0.25, "cursor.left.down": 1 };
		const given = request(socket, "render", { time: 0, width: 8, height: 8, live });
		await settle();
		expect(renders).toEqual([{ time: 0, width: 8, height: 8, live }]);
		expect(socket.replyTo(given)?.error).toBeUndefined();
		const wrong = request(socket, "render", { time: 0, width: 8, height: 8, live: { a: "x" } });
		await settle();
		expect(String(socket.replyTo(wrong)?.error)).toContain("live takes numbers");
		expect(renders.length).toBe(1);
	});

	it("refuses a render without a whole-pixel size", async () => {
		const { socket, renders } = attached();
		const id = request(socket, "render", { time: 0, width: 0, height: 32 });
		await settle();
		expect(String(socket.replyTo(id)?.error)).toContain("whole pixels");
		expect(renders).toEqual([]);
	});

	it("answers an unknown method with an error", async () => {
		const { socket } = attached();
		const id = request(socket, "teleport", {});
		await settle();
		expect(socket.replyTo(id)?.error).toBe("The editor doesn't handle teleport.");
	});

	it("keeps requests in order", async () => {
		const { graph, socket } = attached();
		const before = nodeCount(graph);
		const first = request(socket, "apply", {
			command: { kind: "batch", args: { ops: [ADD_SIN] } },
		});
		const second = request(socket, "apply", { command: { kind: "undo" } });
		await settle();
		expect(socket.replyTo(first)).toBeDefined();
		expect(socket.replyTo(second)?.result).toMatchObject({ moved: true });
		expect(nodeCount(graph)).toBe(before);
	});
});

describe("LiveBridge changed events", () => {
	it("sends changed after a user edit, once the edits pause", async () => {
		const { graph, bridge, socket } = attached();
		graph.apply(ADD_SIN);
		bridge.edited();
		await settle();
		expect(socket.sent.filter((m) => m.event === "changed")).toHaveLength(1);
	});

	it("doesn't echo the agent's own edits", async () => {
		const { bridge, socket } = attached();
		request(socket, "apply", { command: { kind: "batch", args: { ops: [ADD_SIN] } } });
		await settle();
		bridge.edited();
		await settle();
		expect(socket.sent.some((m) => m.event === "changed")).toBe(false);
	});

	it("does nothing when nothing is attached", () => {
		const graph = new GraphManager();
		const { transport, sockets } = fakeTransport();
		const bridge = new LiveBridge({
			graph,
			transport,
			render: () => Promise.reject(new Error()),
		});
		bridge.edited();
		expect(sockets).toEqual([]);
	});
});
