import type { AgentSocket, AgentTransport, Host } from "./host";

/** A browser's WebSocket, as an agent socket. */
function webSocket(url: string): AgentSocket {
	const socket = new WebSocket(url);
	const agent: AgentSocket = {
		onopen: null,
		onmessage: null,
		onclose: null,
		send: (text) => {
			socket.send(text);
		},
		close: () => {
			socket.close();
		},
	};
	socket.onopen = () => {
		agent.onopen?.();
	};
	socket.onmessage = (event: MessageEvent) => {
		if (typeof event.data === "string") agent.onmessage?.(event.data);
	};
	socket.onclose = () => {
		agent.onclose?.();
	};
	return agent;
}

const agent: AgentTransport = { open: webSocket };

/** The editor in a browser page. */
export const webHost: Host = { agent };
