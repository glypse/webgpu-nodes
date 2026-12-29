/**
 * The files body tracking loads, and what each is checked against. `packages/player/scripts/tracking-files.ts` puts
 * them under the site's `tracking/` folder; the worker loads them from there, and the editor shows
 * what a choice of models comes to.
 *
 * The runtime is MediaPipe's own, from the package `packages/player` pins. The models are the
 * LiteRT conversions of Google's models that Hugging Face hosts under `litert-community`, pinned to
 * the commit that was checked. Each file's size and SHA-256 are written here, so a changed or
 * truncated download is an error, not a model that quietly differs.
 */

/** The version of `@mediapipe/tasks-vision` the player pins, and the runtime files it has. */
export const TRACKING_RUNTIME_PACKAGE = "@mediapipe/tasks-vision";
export const TRACKING_RUNTIME_VERSION = "1.5.0";

/** Body models: lite is the fastest, heavy the most accurate. */
export type BodyQuality = "lite" | "full" | "heavy";

export type TrackingModel = "hands" | "face" | `body-${BodyQuality}`;

/** Where a file comes from: a file of the runtime package, or an address to download it from. */
export type TrackingSource = { package: string } | { url: string };

export type TrackingFile = {
	/** Where it is served, relative to the tracking folder. */
	path: string;
	bytes: number;
	sha256: string;
	from: TrackingSource;
};

const HF = "https://huggingface.co/litert-community";

/** The runtime's loader and binary, which `FilesetResolver.forVisionTasks(base, false)` asks for under `base`. */
export const TRACKING_RUNTIME_FILES: readonly TrackingFile[] = [
	{
		path: "wasm/vision_wasm_internal.js",
		bytes: 345233,
		sha256: "67b4ad679449712b3711f2979a580f893980e05e6ccec74c89149094387ed8b4",
		from: { package: "wasm/vision_wasm_internal.js" },
	},
	{
		path: "wasm/vision_wasm_internal.wasm",
		bytes: 13793926,
		sha256: "19a52123f13011bc106556d5c40f5deda922e01220ebb9acca9b2c7292bd0122",
		from: { package: "wasm/vision_wasm_internal.wasm" },
	},
];

/** The models, each served under `models/`. */
export const TRACKING_MODEL_FILES: Readonly<Record<TrackingModel, TrackingFile>> = {
	hands: {
		path: "models/hand_landmarker.task",
		bytes: 7819105,
		sha256: "fbc2a30080c3c557093b5ddfc334698132eb341044ccee322ccf8bcf3607cde1",
		from: {
			url: `${HF}/MediaPipe-HandLandmarker-Full/resolve/74806d5014cdd5bd6ce94a80a0e4e93ae4cf2f9b/hand_landmarker.task`,
		},
	},
	"body-lite": {
		path: "models/pose_landmarker_lite.task",
		bytes: 5777746,
		sha256: "59929e1d1ee95287735ddd833b19cf4ac46d29bc7afddbbf6753c459690d574a",
		from: {
			url: `${HF}/MediaPipe-PoseLandmarker-Lite/resolve/105f65fd3484e46a25fe517a3722932d4392083c/pose_landmarker_lite.task`,
		},
	},
	"body-full": {
		path: "models/pose_landmarker_full.task",
		bytes: 9398198,
		sha256: "4eaa5eb7a98365221087693fcc286334cf0858e2eb6e15b506aa4a7ecdcec4ad",
		from: {
			url: `${HF}/MediaPipe-PoseLandmarker-Full/resolve/e356612f3ba14ec42a14f14d0d7d0a14d450de59/pose_landmarker_full.task`,
		},
	},
	"body-heavy": {
		path: "models/pose_landmarker_heavy.task",
		bytes: 30664242,
		sha256: "64437af838a65d18e5ba7a0d39b465540069bc8aae8308de3e318aad31fcbc7b",
		from: {
			url: `${HF}/MediaPipe-PoseLandmarker-Heavy/resolve/8a9deee6a176119dbaf22006b4a1db71fd889d82/pose_landmarker_heavy.task`,
		},
	},
	face: {
		path: "models/face_landmarker.task",
		bytes: 3758596,
		sha256: "64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff",
		from: {
			url: `${HF}/MediaPipe-FaceLandmarker/resolve/cfb66f449dc5cb9f8dada3d52174d4cdae1c9ef1/face_landmarker.task`,
		},
	},
};

/** Every file a choice of models needs: the runtime, and the chosen models. */
export function trackingFiles(models: readonly TrackingModel[]): TrackingFile[] {
	return [...TRACKING_RUNTIME_FILES, ...models.map((model) => TRACKING_MODEL_FILES[model])];
}

/** The models a tracker on these models and quality uses, as `trackingFiles` takes them. */
export function trackingModels(choice: {
	hands: boolean;
	body: boolean;
	face: boolean;
	quality: BodyQuality;
}): TrackingModel[] {
	const models: TrackingModel[] = [];
	if (choice.hands) models.push("hands");
	if (choice.body) models.push(`body-${choice.quality}`);
	if (choice.face) models.push("face");
	return models;
}

/** The bytes a choice of models comes to on disk, for the editor to show before a download. */
export function trackingBytes(models: readonly TrackingModel[]): number {
	return trackingFiles(models).reduce((sum, file) => sum + file.bytes, 0);
}

/** Throws, naming the file, when what was read isn't the file the table has. */
export function verifyTrackingFile(
	file: TrackingFile,
	found: { bytes: number; sha256: string },
): void {
	if (found.bytes !== file.bytes) {
		throw new Error(
			`${file.path} is ${String(found.bytes)} bytes, expected ${String(file.bytes)}`,
		);
	}
	if (found.sha256 !== file.sha256) {
		throw new Error(`${file.path} has SHA-256 ${found.sha256}, expected ${file.sha256}`);
	}
}
