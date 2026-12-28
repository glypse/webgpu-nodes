/** What is asked of a camera, which gives the nearest it has. Asked nothing, Chrome gives 640 by 480. */
const WANTED = {
	width: { ideal: 1920 },
	height: { ideal: 1080 },
	frameRate: { ideal: 30 },
} satisfies MediaTrackConstraints;

/** Why a camera gives no picture, for a host to tell. */
export type CameraProblem = "refused" | "none" | "busy" | "insecure" | "policy" | "unsupported";

export type CameraNotice = { problem: CameraProblem; title: string; message: string };

const MESSAGES: Record<CameraProblem, string> = {
	refused: "The camera was refused. Allow it for this page in the browser's site settings.",
	none: "No camera was found.",
	busy: "The camera can't be opened: another program may be using it.",
	insecure: "A camera can only be opened from a secure page (HTTPS).",
	policy: 'This page\'s permissions policy blocks the camera (inside an iframe, it needs allow="camera").',
	unsupported: "This browser can't open a camera.",
};

/** What the page gives the cameras: its `mediaDevices`, when it can be used, and a video element. */
export type CameraEnv = {
	/** Undefined outside a secure page, and in a browser with no cameras. */
	devices:
		Pick<MediaDevices, "getUserMedia" | "addEventListener" | "removeEventListener"> | undefined;
	secure: boolean;
	/** A silent element a stream plays in, which `requestVideoFrameCallback` tells new frames of. */
	video: () => HTMLVideoElement;
};

export function pageCameraEnv(): CameraEnv {
	return {
		// Undefined outside secure contexts, which the DOM types don't say.
		devices: (navigator as Partial<Navigator>).mediaDevices,
		secure: globalThis.isSecureContext,
		video: () => {
			const video = document.createElement("video");
			video.muted = true;
			video.playsInline = true;
			return video;
		},
	};
}

/** The latest picture of a camera: what a texture is uploaded from when `version` is new. */
export type CameraPicture = {
	/** Changes with every new picture, and never repeats for another stream. */
	version: number;
	width: number;
	height: number;
	/** What `new VideoFrame(source)` takes. */
	source: CanvasImageSource;
};

/** What a media library reads cameras from; tests and the fixture harness give their own. */
export type CameraPictures = {
	picture(device: string): CameraPicture | undefined;
};

type Entry = {
	device: string;
	/** Leases naming it. */
	users: number;
	stream?: MediaStream;
	video?: HTMLVideoElement;
	version: number;
	width: number;
	height: number;
	problem?: { problem: CameraProblem; message: string };
	/** Bumped by each start, so one that was stopped or restarted meanwhile ends quietly. */
	generation: number;
};

type Lease = {
	devices: readonly string[];
	onNotice: ((notice: CameraNotice | undefined) => void) | undefined;
	told: string | undefined;
};

function problemOf(error: unknown): { problem: CameraProblem; message: string } {
	const name = error instanceof Error ? error.name : "";
	const text = error instanceof Error ? error.message : "";
	let problem: CameraProblem;
	switch (name) {
		case "NotAllowedError":
		case "PermissionDeniedError":
		case "SecurityError":
			problem = /polic/i.test(text)
				? "policy"
				: name === "SecurityError"
					? "insecure"
					: "refused";
			break;
		case "NotFoundError":
		case "OverconstrainedError":
		case "DevicesNotFoundError":
			problem = "none";
			break;
		case "NotReadableError":
		case "TrackStartError":
		case "AbortError":
			problem = "busy";
			break;
		default:
			problem = "unsupported";
	}
	return { problem, message: MESSAGES[problem] };
}

/**
 * The cameras a page has open for the plans reading them: one stream for each device however many
 * plans or nodes read it, opened when the first lease names it (which is when the browser asks
 * for permission) and stopped, the camera's light with it, when the last lease is released.
 */
export class Cameras implements CameraPictures {
	private entries = new Map<string, Entry>();
	private leases = new Set<Lease>();
	private serial = 0;
	private watching = false;
	/** Told when a camera showed its first picture, or its size changed, with the device. */
	onPicture: (device: string) => void = () => undefined;

	constructor(private readonly env: CameraEnv = pageCameraEnv()) {}

	/**
	 * Opens the cameras `devices` name (the default camera is `""`) for as long as the lease is held.
	 * `onNotice` is told why one gives no picture, and with `undefined` once none is wrong.
	 */
	lease(
		devices: readonly string[],
		onNotice?: (notice: CameraNotice | undefined) => void,
	): () => void {
		const lease: Lease = { devices: [...new Set(devices)], onNotice, told: undefined };
		this.leases.add(lease);
		for (const device of lease.devices) this.acquire(device);
		this.tell();
		let released = false;
		return () => {
			if (released) return;
			released = true;
			this.leases.delete(lease);
			for (const device of lease.devices) this.release(device);
			this.tell();
		};
	}

	picture(device: string): CameraPicture | undefined {
		const entry = this.entries.get(device);
		if (!entry?.video || entry.version === 0) return undefined;
		return {
			version: entry.version,
			width: entry.width,
			height: entry.height,
			source: entry.video,
		};
	}

	/** How many streams are open, for tests. */
	get open(): number {
		return [...this.entries.values()].filter((entry) => entry.stream).length;
	}

	private acquire(device: string) {
		let entry = this.entries.get(device);
		if (entry) {
			entry.users += 1;
			return;
		}
		entry = {
			device,
			users: 1,
			version: 0,
			width: 1,
			height: 1,
			generation: 0,
		};
		this.entries.set(device, entry);
		this.watch();
		void this.start(entry);
	}

	private release(device: string) {
		const entry = this.entries.get(device);
		if (!entry) return;
		entry.users -= 1;
		if (entry.users > 0) return;
		this.stop(entry);
		this.entries.delete(device);
		if (this.entries.size === 0) this.unwatch();
	}

	private stop(entry: Entry) {
		entry.generation += 1;
		for (const track of entry.stream?.getTracks() ?? []) track.stop();
		if (entry.video) {
			entry.video.pause();
			entry.video.srcObject = null;
		}
		entry.stream = undefined;
		entry.video = undefined;
		entry.version = 0;
	}

	private async start(entry: Entry) {
		this.stop(entry);
		const generation = entry.generation;
		const { devices } = this.env;
		if (!devices) {
			this.fail(entry, this.env.secure ? "unsupported" : "insecure");
			return;
		}
		let stream: MediaStream;
		try {
			stream = await devices.getUserMedia({
				video: {
					...WANTED,
					// A device id is the browser's own, for one site: on another machine or page it
					// isn't known, and the default camera is taken instead.
					...(entry.device ? { deviceId: { ideal: entry.device } } : {}),
				},
			});
		} catch (error) {
			if (generation === entry.generation) this.settle(entry, problemOf(error));
			return;
		}
		if (generation !== entry.generation) {
			for (const track of stream.getTracks()) track.stop();
			return;
		}
		const video = this.env.video();
		video.srcObject = stream;
		entry.stream = stream;
		entry.video = video;
		for (const track of stream.getTracks()) {
			track.addEventListener("ended", () => {
				if (generation !== entry.generation) return;
				this.stop(entry);
				this.settle(entry, { problem: "none", message: "The camera was disconnected." });
			});
		}
		try {
			await video.play();
		} catch (error) {
			if (generation !== entry.generation) return;
			this.stop(entry);
			this.settle(entry, problemOf(error));
			return;
		}
		if (generation !== entry.generation) return;
		this.settle(entry, undefined);
		const next = () => {
			video.requestVideoFrameCallback((_now, metadata) => {
				if (generation !== entry.generation) return;
				const first = entry.version === 0;
				const resized = entry.width !== metadata.width || entry.height !== metadata.height;
				entry.width = metadata.width;
				entry.height = metadata.height;
				entry.version = ++this.serial;
				if (first || resized) this.onPicture(entry.device);
				next();
			});
		};
		next();
	}

	private fail(entry: Entry, problem: CameraProblem) {
		this.settle(entry, { problem, message: MESSAGES[problem] });
	}

	private settle(entry: Entry, problem: Entry["problem"]) {
		entry.problem = problem;
		this.tell();
	}

	/** Tells each lease what is wrong with the devices it reads, when that changed. */
	private tell() {
		for (const lease of this.leases) {
			const wrong = lease.devices
				.map((device) => this.entries.get(device)?.problem)
				.find((problem) => problem !== undefined);
			const key = wrong && `${wrong.problem}:${wrong.message}`;
			if (key === lease.told) continue;
			lease.told = key;
			lease.onNotice?.(
				wrong && {
					problem: wrong.problem,
					title: "Camera unavailable",
					message: wrong.message,
				},
			);
		}
	}

	private readonly changed = () => {
		// A camera plugged in, or one unplugged: the ones that gave nothing are tried again.
		for (const entry of this.entries.values()) {
			if (entry.problem && entry.problem.problem !== "refused") void this.start(entry);
		}
	};

	private watch() {
		if (this.watching) return;
		this.watching = true;
		this.env.devices?.addEventListener("devicechange", this.changed);
	}

	private unwatch() {
		this.watching = false;
		this.env.devices?.removeEventListener("devicechange", this.changed);
	}
}

/** A camera the browser lists, by its id. */
export type CameraDevice = { id: string; label: string };

/**
 * The cameras the browser lists, once the page has been given permission (until then the browser
 * gives no label, and no id that holds): none before.
 */
export async function listCameras(
	devices: Pick<MediaDevices, "enumerateDevices"> | undefined = (navigator as Partial<Navigator>)
		.mediaDevices,
): Promise<CameraDevice[]> {
	if (!devices) return [];
	const all = await devices.enumerateDevices();
	return all
		.filter((device) => device.kind === "videoinput" && device.label !== "")
		.map((device) => ({ id: device.deviceId, label: device.label }));
}
