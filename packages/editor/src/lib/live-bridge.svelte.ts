import type { Command } from "$core";
import type { Size } from "$runtime";
import { createContext } from "svelte";

import type { GraphManager } from "./graph-manager.svelte";
import type { AgentSocket, AgentTransport } from "./host/host";

/** The protocol version the server and the editor both speak (`mcp-server`'s LIVE.md). */
export const LIVE_PROTOCOL = 1;
/** The port the server listens on unless told otherwise. */
export const DEFAULT_LIVE_PORT = 47821;

/** Quiet time after an edit before `changed` is sent, so a drag is one message. */
const CHANGE_DELAY_MS = 500;

export type LiveStatus =
	| { kind: "idle" }
	| { kind: "connecting"; url: string }
	| { kind: "attached"; url: string; projectName: string };

/** The last request the agent sent, and when it arrived. */
export type LiveRequest = { method: string; at: number };

export type LiveBridgeOptions = {
	graph: GraphManager;
	transport: AgentTransport;
	/** Draws the frame at `time` seconds at `size`, as a PNG. */
	render: (time: number, size: Size, live: Record<string, number>) => Promise<Blob>;
	/** The quiet time before `changed` is sent; the default is for the editor. */
	changeDelayMs?: number;
};

/**
 * The editor's side of the live bridge: a connection out to the agent's MCP
 * server, over which the agent's edits land in this editor's model and undo
 * history. Connecting is always the user's request with the pairing code; the
 * bridge never connects by itself, and it doesn't reconnect after a loss.
 *
 * The wire format is `packages/core/crates/mcp-server/LIVE.md`.
 */
export class LiveBridge {
	status = $state<LiveStatus>({ kind: "idle" });
	/** What the user needs to read about the connection: a refusal, a loss. */
	problem = $state<string | null>(null);
	lastRequest = $state<LiveRequest | null>(null);
	/** Whether the connect dialog is open. */
	dialogOpen = $state(false);

	private readonly graph: GraphManager;
	private readonly transport: AgentTransport;
	private readonly render: LiveBridgeOptions["render"];
	private readonly changeDelayMs: number;
	private socket: AgentSocket | undefined;
	/** Requests not yet answered, in the order they came. */
	private pending = 0;
	private queue: Promise<void> = Promise.resolve();
	/** The project as the agent last saw it: `changed` is sent only for a difference. */
	private synced = "";
	private changeTimer: ReturnType<typeof setTimeout> | undefined;

	constructor(options: LiveBridgeOptions) {
		this.graph = options.graph;
		this.transport = options.transport;
		this.render = options.render;
		this.changeDelayMs = options.changeDelayMs ?? CHANGE_DELAY_MS;
	}

	get attached(): boolean {
		return this.status.kind === "attached";
	}

	/**
	 * Pairs with the server on `port` with the pairing code it printed. A
	 * connection already open is left as it is. Case, spaces and dashes in the code don't matter.
	 */
	pair(port: number, typed: string): void {
		if (this.socket) return;
		if (!Number.isInteger(port) || port < 1 || port > 65535) {
			this.problem = "The port is a number from 1 to 65535.";
			return;
		}
		const code = typed.toUpperCase().replace(/[\s-]/g, "");
		if (!/^[A-HJ-NP-Z2-9]{8}$/.test(code)) {
			this.problem =
				"The pairing code is eight letters and digits: the one live_status shows.";
			return;
		}
		const url = `ws://127.0.0.1:${String(port)}`;
		const socket = this.transport.open(url);
		this.socket = socket;
		this.problem = null;
		this.status = { kind: "connecting", url };
		socket.onopen = () => {
			this.send(socket, {
				event: "hello",
				protocol: LIVE_PROTOCOL,
				app: "editor",
				projectName: this.projectName(),
				code,
			});
		};
		socket.onmessage = (text) => {
			this.receive(socket, text, url);
		};
		socket.onclose = () => {
			this.lost(socket, port);
		};
	}

	/** Says goodbye and closes the connection, if there is one. */
	disconnect(): void {
		const socket = this.socket;
		if (!socket) return;
		if (this.attached) this.send(socket, { event: "closing" });
		this.end(socket);
	}

	/**
	 * Records that the project may have changed. The editor calls it on each
	 * edit; it sends `changed` once the edits pause, and only if the project
	 * differs from what the agent last saw, so the agent's own edits don't echo.
	 */
	edited(): void {
		if (!this.attached) return;
		clearTimeout(this.changeTimer);
		this.changeTimer = setTimeout(() => {
			this.changeTimer = undefined;
			this.reportChange();
		}, this.changeDelayMs);
	}

	private reportChange(): void {
		const socket = this.socket;
		// The server ignores `changed` while a request is pending; the next edit reports it.
		if (!socket || !this.attached || this.pending > 0) return;
		const now = this.graph.getProjectJson();
		if (now === this.synced) return;
		this.synced = now;
		this.send(socket, { event: "changed" });
	}

	private receive(socket: AgentSocket, text: string, url: string): void {
		if (socket !== this.socket) return;
		let message: unknown;
		try {
			message = JSON.parse(text);
		} catch {
			this.end(socket, "The agent sent a message that isn't JSON.");
			return;
		}
		if (!isRecord(message)) return;
		if (message.event === "attached") {
			if (this.status.kind !== "connecting") return;
			this.status = { kind: "attached", url, projectName: this.projectName() };
			this.synced = this.graph.getProjectJson();
			return;
		}
		if (message.event === "refused") {
			const reason =
				typeof message.reason === "string" ? message.reason : "for no reason given";
			this.end(socket, `The editor was refused: ${reason}`);
			return;
		}
		if (typeof message.id === "number" && typeof message.method === "string") {
			if (this.status.kind !== "attached") return;
			this.pending++;
			const id = message.id;
			const method = message.method;
			const params = message.params;
			this.queue = this.queue.then(() => this.answer(socket, id, method, params));
		}
	}

	private async answer(
		socket: AgentSocket,
		id: number,
		method: string,
		params: unknown,
	): Promise<void> {
		// A request whose connection ended before its turn is dropped, not run.
		if (socket !== this.socket) return;
		this.lastRequest = { method, at: Date.now() };
		let reply: Record<string, unknown>;
		try {
			reply = { id, result: (await this.handle(method, params)) ?? null };
		} catch (error) {
			reply = { id, error: error instanceof Error ? error.message : String(error) };
		}
		this.pending = Math.max(0, this.pending - 1);
		this.synced = this.graph.getProjectJson();
		if (socket === this.socket && this.attached) this.send(socket, reply);
	}

	private async handle(method: string, params: unknown): Promise<unknown> {
		const args = isRecord(params) ? params : {};
		switch (method) {
			case "apply":
				return this.apply(args.command);
			case "read":
				return this.read(args.query);
			case "info":
				return {
					projectJson: this.graph.getProjectJson(),
					place: this.graph.fileName ?? "unsaved",
					history: this.graph.historyCounts,
					unsavedChanges: this.graph.hasUnsavedChanges(),
					filesLoaded: this.graph.assets
						.filter((asset) => this.graph.assetFiles.get(asset.id) !== undefined)
						.map((asset) => asset.file),
				};
			case "save":
				return { location: await this.graph.save() };
			case "render":
				return { png: await blobToBase64(await this.renderFrame(args)) };
			default:
				throw new Error(`The editor doesn't handle ${method}.`);
		}
	}

	/** A batch, or undo or redo: the commands the protocol's `apply` takes. */
	private apply(value: unknown): unknown {
		if (!isRecord(value) || typeof value.kind !== "string") {
			throw new Error("apply takes a command with a kind.");
		}
		// The command's shape is the core's to check: an unknown one is refused there.
		const command = value as Command;
		if (command.kind === "batch") {
			const before: unknown = JSON.parse(this.graph.getProjectJson());
			// An edit arriving in the middle of the user's drag or typing is its own step.
			const applied =
				command.args.dryRun === true
					? this.graph.applied(command)
					: this.graph.gestures.separately(() => this.graph.applied(command));
			return { applied, before };
		}
		if (command.kind === "undo" || command.kind === "redo") {
			const prior = this.graph.historyCounts;
			this.graph.apply(command);
			const history = this.graph.historyCounts;
			const moved =
				command.kind === "undo" ? history.undo < prior.undo : history.redo < prior.redo;
			return { moved, history };
		}
		throw new Error(`apply takes a batch, undo or redo, not ${command.kind}.`);
	}

	private read(query: unknown): unknown {
		if (!isRecord(query) || typeof query.kind !== "string") {
			throw new Error("read takes a query with a kind.");
		}
		if (query.kind !== "diagnostics")
			return this.graph.query({ kind: query.kind, args: query.args });
		const args = isRecord(query.args) ? query.args : {};
		const withFile = this.graph.assets
			.filter((asset) => this.graph.assetFiles.get(asset.id) !== undefined)
			.map((asset) => asset.id);
		return this.graph.query({ kind: "diagnostics", args: { ...args, withFile } });
	}

	private renderFrame(args: Record<string, unknown>): Promise<Blob> {
		const { time, width, height } = args;
		if (typeof time !== "number" || !Number.isFinite(time) || time < 0) {
			throw new Error("render needs a time in seconds, 0 or more.");
		}
		if (!isPixels(width) || !isPixels(height)) {
			throw new Error("render needs a width and a height in whole pixels, up to 8192.");
		}
		const { live = {} } = args;
		if (
			!isRecord(live) ||
			!Object.values(live).every(
				(value) => typeof value === "number" && Number.isFinite(value),
			)
		) {
			throw new Error('render\'s live takes numbers by name, such as { "cursor.x": 0.25 }.');
		}
		return this.render(time, { width, height }, live as Record<string, number>);
	}

	/** The connection closed. Before it was attached, nothing on the port answered the hello. */
	private lost(socket: AgentSocket, port: number): void {
		if (socket !== this.socket) return;
		const wasAttached = this.attached;
		this.forget(socket);
		this.problem = wasAttached
			? "The agent disconnected."
			: `Nothing answered on 127.0.0.1:${String(port)}. Ask the agent to call live_status, then connect again.`;
	}

	/** Closes `socket` on our side, ending the connection with an optional message. */
	private end(socket: AgentSocket, problem: string | null = null): void {
		if (socket !== this.socket) return;
		this.forget(socket);
		this.problem = problem;
		socket.close();
	}

	private forget(socket: AgentSocket): void {
		socket.onopen = null;
		socket.onmessage = null;
		socket.onclose = null;
		this.socket = undefined;
		this.status = { kind: "idle" };
		this.pending = 0;
		clearTimeout(this.changeTimer);
		this.changeTimer = undefined;
	}

	private send(socket: AgentSocket, message: Record<string, unknown>): void {
		socket.send(JSON.stringify(message));
	}

	private projectName(): string {
		const name = this.graph.fileName;
		if (!name) return "Untitled";
		const dot = name.lastIndexOf(".");
		return dot > 0 ? name.slice(0, dot) : name;
	}
}

export const [getLiveBridge, setLiveBridge] = createContext<LiveBridge>();

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Whole pixel sizes the render accepts: at most 8192 on a side. */
function isPixels(value: unknown): value is number {
	return typeof value === "number" && Number.isInteger(value) && value > 0 && value <= 8192;
}

/** A blob's bytes as base64, in chunks, so a large image doesn't overflow the stack. */
async function blobToBase64(blob: Blob): Promise<string> {
	const bytes = new Uint8Array(await blob.arrayBuffer());
	let binary = "";
	for (let i = 0; i < bytes.length; i += 0x8000) {
		binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
	}
	return btoa(binary);
}
