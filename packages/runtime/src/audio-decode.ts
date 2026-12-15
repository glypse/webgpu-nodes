import { type AudioClip, pcmClip, wavClip } from "$core";

/** Whether `bytes` is a RIFF/WAVE file, which the core reads itself. */
export function isWav(bytes: Uint8Array): boolean {
	const text = (from: number) => String.fromCharCode(...bytes.subarray(from, from + 4));
	return bytes.length >= 12 && text(0) === "RIFF" && text(8) === "WAVE";
}

/**
 * A file's audio as a clip for analysis. WAV is read by the core; any other
 * format is decoded by the browser, and its channels go to the core, which
 * resamples them as it does WAV.
 */
export async function decodeClip(bytes: Uint8Array): Promise<AudioClip> {
	if (isWav(bytes)) return wavClip(bytes);
	const context = new OfflineAudioContext(1, 1, 48_000);
	// decodeAudioData takes the buffer, so a copy is given.
	const copy = bytes.slice().buffer;
	const decoded = await context.decodeAudioData(copy);
	const frames = decoded.length;
	const samples = new Float32Array(decoded.numberOfChannels * frames);
	for (let c = 0; c < decoded.numberOfChannels; c++) {
		samples.set(decoded.getChannelData(c), c * frames);
	}
	return pcmClip(samples, decoded.numberOfChannels, decoded.sampleRate);
}
