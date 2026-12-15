import { analyseAudio, newAudioSet } from "$core";
import { decodeClip } from "$runtime";

import {
	ANALYSIS_WORKER_READY,
	type AnalysisReply,
	type AnalysisRequest,
} from "./analysis-protocol";

async function analyse({ project, files }: AnalysisRequest): Promise<Uint8Array<ArrayBuffer>> {
	const clips = newAudioSet();
	try {
		for (const file of files) {
			const clip = await decodeClip(file.bytes);
			try {
				clips.add(file.id, clip);
			} finally {
				clip.free();
			}
		}
		const track = analyseAudio(project, clips);
		try {
			return new Uint8Array(track.toBytes());
		} finally {
			track.free();
		}
	} finally {
		clips.free();
	}
}

addEventListener("message", (event: MessageEvent<AnalysisRequest>) => {
	const id = event.data.id;
	analyse(event.data).then(
		(bytes) => {
			const reply: AnalysisReply = { id, bytes };
			postMessage(reply, { transfer: [bytes.buffer] });
		},
		(error: unknown) => {
			const reply: AnalysisReply = {
				id,
				error: error instanceof Error ? error.message : String(error),
			};
			postMessage(reply);
		},
	);
});

postMessage(ANALYSIS_WORKER_READY);
