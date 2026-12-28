import { describe, expect, test } from "bun:test";

import {
	type CameraEnv,
	type CameraNotice,
	type CameraProblem,
	Cameras,
	listCameras,
} from "./camera";

type Track = {
	stopped: boolean;
	stop(): void;
	addEventListener: (type: string, f: () => void) => void;
};

/** A stream with one track the test can end, as unplugging a camera does. */
function makeStream() {
	const listeners: (() => void)[] = [];
	const track: Track = {
		stopped: false,
		stop() {
			this.stopped = true;
		},
		addEventListener: (_type, listener) => {
			listeners.push(listener);
		},
	};
	const stream = { getTracks: () => [track] } as unknown as MediaStream;
	return {
		stream,
		track,
		unplug: () => {
			for (const listener of listeners) listener();
		},
	};
}

/** A video element that plays what it is given and shows a new frame when the test says. */
function makeVideo() {
	let callback: VideoFrameRequestCallback | undefined;
	const video = {
		srcObject: null as MediaProvider | null,
		play: () => Promise.resolve(),
		pause: () => undefined,
		requestVideoFrameCallback: (next: VideoFrameRequestCallback) => {
			callback = next;
			return 1;
		},
	};
	return {
		video: video as unknown as HTMLVideoElement,
		frame: (width = 640, height = 480) => {
			const next = callback;
			callback = undefined;
			next?.(0, { width, height } as VideoFrameCallbackMetadata);
		},
	};
}

type Request = MediaStreamConstraints;

/** A page's `mediaDevices`, which the test decides what it answers. */
function world(answer: (request: Request, call: number) => Promise<MediaStream>) {
	const requests: Request[] = [];
	const listeners = new Set<() => void>();
	const videos: ReturnType<typeof makeVideo>[] = [];
	const env: CameraEnv = {
		devices: {
			getUserMedia: (request) => {
				requests.push(request ?? {});
				return answer(request ?? {}, requests.length);
			},
			addEventListener: ((_type: string, listener: () => void) => {
				listeners.add(listener);
			}) as MediaDevices["addEventListener"],
			removeEventListener: ((_type: string, listener: () => void) => {
				listeners.delete(listener);
			}) as MediaDevices["removeEventListener"],
		},
		secure: true,
		video: () => {
			const made = makeVideo();
			videos.push(made);
			return made.video;
		},
	};
	return {
		env,
		requests,
		videos,
		plug: () => {
			for (const listener of [...listeners]) listener();
		},
		watching: () => listeners.size,
	};
}

const settled = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

function rejecting(name: string, message = "") {
	const error = new Error(message);
	error.name = name;
	return Promise.reject(error);
}

function noticesOf(cameras: Cameras, devices: string[]) {
	const told: (CameraNotice | undefined)[] = [];
	const release = cameras.lease(devices, (notice) => told.push(notice));
	return { told, release };
}

describe("Cameras", () => {
	test("two leases on one device share one stream, which stops with the last", async () => {
		const made = makeStream();
		const w = world(() => Promise.resolve(made.stream));
		const cameras = new Cameras(w.env);
		const first = cameras.lease(["a"]);
		const second = cameras.lease(["a", ""]);
		await settled();
		expect(w.requests.length).toBe(2);
		expect(w.requests.filter((r) => JSON.stringify(r.video).includes('"a"')).length).toBe(1);
		first();
		expect(made.track.stopped).toBe(false);
		second();
		expect(made.track.stopped).toBe(true);
		expect(cameras.open).toBe(0);
		expect(w.watching()).toBe(0);
	});

	test("a camera is asked for in full HD, and a named one by an ideal id", async () => {
		const w = world(() => Promise.resolve(makeStream().stream));
		const cameras = new Cameras(w.env);
		cameras.lease([""]);
		cameras.lease(["id1"]);
		await settled();
		const size = { width: { ideal: 1920 }, height: { ideal: 1080 }, frameRate: { ideal: 30 } };
		expect(w.requests.map((r) => r.video)).toEqual([
			size,
			{ ...size, deviceId: { ideal: "id1" } },
		]);
	});

	test("a picture appears with the first frame and its version changes with each one", async () => {
		const w = world(() => Promise.resolve(makeStream().stream));
		const cameras = new Cameras(w.env);
		const shown: string[] = [];
		cameras.onPicture = (device) => shown.push(device);
		cameras.lease([""]);
		await settled();
		expect(cameras.picture("")).toBeUndefined();
		w.videos[0]?.frame(320, 240);
		const first = cameras.picture("");
		expect(first).toMatchObject({ width: 320, height: 240 });
		w.videos[0]?.frame(320, 240);
		expect(cameras.picture("")?.version).toBeGreaterThan(first?.version ?? 0);
		// Only the first frame is told: a playing project draws the others by itself.
		expect(shown).toEqual([""]);
		w.videos[0]?.frame(640, 480);
		expect(shown).toEqual(["", ""]);
	});

	test("each refusal is told with its reason, and nothing is told while all is well", async () => {
		const reasons: [string, string, CameraProblem][] = [
			["NotAllowedError", "Permission denied", "refused"],
			["NotAllowedError", "Permissions policy violation: camera is not allowed", "policy"],
			["NotFoundError", "", "none"],
			["NotReadableError", "", "busy"],
			["SecurityError", "", "insecure"],
			["TypeError", "", "unsupported"],
		];
		for (const [name, message, problem] of reasons) {
			const w = world(() => rejecting(name, message));
			const { told } = noticesOf(new Cameras(w.env), [""]);
			await settled();
			expect(told.map((notice) => notice?.problem)).toEqual([problem]);
			expect(told[0]?.message.length).toBeGreaterThan(10);
		}
		const fine = world(() => Promise.resolve(makeStream().stream));
		const { told } = noticesOf(new Cameras(fine.env), [""]);
		await settled();
		expect(told).toEqual([]);
	});

	test("a page with no media devices says why: insecure, or unsupported", async () => {
		const w = world(() => Promise.resolve(makeStream().stream));
		for (const [secure, problem] of [
			[false, "insecure"],
			[true, "unsupported"],
		] as const) {
			const { told } = noticesOf(new Cameras({ ...w.env, devices: undefined, secure }), [""]);
			await settled();
			expect(told.map((notice) => notice?.problem)).toEqual([problem]);
		}
	});

	test("a lease released before the browser answered leaves no stream open", async () => {
		const made = makeStream();
		let answer: (stream: MediaStream) => void = () => undefined;
		const w = world(() => new Promise((resolve) => (answer = resolve)));
		const cameras = new Cameras(w.env);
		const release = cameras.lease([""]);
		release();
		answer(made.stream);
		await settled();
		expect(made.track.stopped).toBe(true);
		expect(cameras.open).toBe(0);
		expect(w.videos.length).toBe(0);
	});

	test("an unplugged camera is told, and comes back when another is plugged in", async () => {
		const first = makeStream();
		const second = makeStream();
		const w = world((_request, call) =>
			Promise.resolve(call === 1 ? first.stream : second.stream),
		);
		const cameras = new Cameras(w.env);
		const { told } = noticesOf(cameras, [""]);
		await settled();
		w.videos[0]?.frame();
		expect(cameras.picture("")).toBeDefined();
		first.unplug();
		expect(cameras.picture("")).toBeUndefined();
		expect(told.map((notice) => notice?.problem)).toEqual(["none"]);
		expect(told[0]?.message).toContain("disconnected");
		w.plug();
		await settled();
		expect(told.map((notice) => notice?.problem)).toEqual(["none", undefined]);
		w.videos[1]?.frame();
		expect(cameras.picture("")).toBeDefined();
	});

	test("a refusal isn't asked again when a device changes, but a lease taken later asks again", async () => {
		const w = world(() => rejecting("NotAllowedError", "Permission denied"));
		const cameras = new Cameras(w.env);
		const first = cameras.lease([""]);
		await settled();
		w.plug();
		await settled();
		expect(w.requests.length).toBe(1);
		first();
		cameras.lease([""]);
		await settled();
		expect(w.requests.length).toBe(2);
	});

	test("a device nothing found is asked for again when one is plugged in", async () => {
		let plugged = false;
		const w = world(() =>
			plugged ? Promise.resolve(makeStream().stream) : rejecting("NotFoundError"),
		);
		const { told } = noticesOf(new Cameras(w.env), [""]);
		await settled();
		plugged = true;
		w.plug();
		await settled();
		expect(told.map((notice) => notice?.problem)).toEqual(["none", undefined]);
	});

	test("a stream that opens and can't play is closed, and says so", async () => {
		const made = makeStream();
		const w = world(() => Promise.resolve(made.stream));
		const video = w.env.video;
		w.env.video = () => Object.assign(video(), { play: () => rejecting("AbortError") });
		const cameras = new Cameras(w.env);
		const { told } = noticesOf(cameras, [""]);
		await settled();
		expect(told.map((notice) => notice?.problem)).toEqual(["busy"]);
		expect(made.track.stopped).toBe(true);
		expect(cameras.open).toBe(0);
	});
});

describe("listCameras", () => {
	const device = (kind: MediaDeviceKind, label: string, id: string) =>
		({ kind, label, deviceId: id }) as MediaDeviceInfo;

	test("lists the cameras the browser names, none before permission gives their labels", async () => {
		const listed = await listCameras({
			enumerateDevices: () =>
				Promise.resolve([
					device("videoinput", "Front", "f"),
					device("audioinput", "Mic", "m"),
					device("videoinput", "", "hidden"),
				]),
		});
		expect(listed).toEqual([{ id: "f", label: "Front" }]);
		expect(await listCameras(undefined)).toEqual([]);
	});
});
