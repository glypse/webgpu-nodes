/**
 * What the editor asks of the environment it runs in. The web host (`web.ts`)
 * implements it in the browser; the desktop app will be a second implementation,
 * so editor code asks the host rather than the browser.
 *
 * Only the agent bridge is behind it so far. The plan also names files, recent
 * projects, the clipboard, opening links and the preview renderer; they join
 * this interface when they're moved behind it.
 */
export type Host = {
	readonly agent: AgentTransport;
};

/** Opens the connection the agent bridge speaks over. */
export type AgentTransport = {
	open(url: string): AgentSocket;
};

/**
 * One connection of text frames. The bridge sets the handlers and sends and
 * closes; a transport calls the handlers as the connection's events come.
 */
export type AgentSocket = {
	onopen: (() => void) | null;
	onmessage: ((text: string) => void) | null;
	onclose: (() => void) | null;
	send(text: string): void;
	close(): void;
};
