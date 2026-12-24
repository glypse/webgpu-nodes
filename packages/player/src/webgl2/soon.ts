let channel: MessageChannel | undefined;
const queued: (() => void)[] = [];

/**
 * Runs `callback` in a later task, not clamped as a timer is. Callbacks queued in one task run
 * together, in the next message, so one posted message serves them all.
 */
export function soon(callback: () => void) {
	if (!channel) {
		channel = new MessageChannel();
		channel.port1.onmessage = () => {
			for (const run of queued.splice(0)) run();
		};
	}
	queued.push(callback);
	channel.port2.postMessage(undefined);
}
