import { GraphModel } from "$core";

import { type CpuReferenceReply, type CpuReferenceRequest, WORKER_READY } from "./cpu-reference";

function evaluatePixels({
	project,
	size: { width, height },
	colorSpace,
	frame,
	pixels,
}: CpuReferenceRequest): Float64Array {
	const model = new GraphModel(project);
	const edge = model.root.edgesByTarget.get("out")?.find((e) => e.targetHandle === "color");
	if (!edge) throw new Error("the output has no link into its color");
	const uvs = new Float64Array(pixels.length * 2);
	for (const [i, [x, y]] of pixels.entries()) {
		uvs[i * 2] = (x + 0.5) / width;
		uvs[i * 2 + 1] = 1 - (y + 0.5) / height;
	}
	return model.cpuEvaluatePixels(
		edge.source,
		edge.sourceHandle,
		{ colorSpace, resolution: [width, height], clock: frame },
		uvs,
	);
}

addEventListener("message", (event: MessageEvent<CpuReferenceRequest>) => {
	let reply: CpuReferenceReply;
	try {
		reply = { values: evaluatePixels(event.data) };
	} catch (error) {
		reply = { error: error instanceof Error ? error.message : String(error) };
	}
	postMessage(reply, { transfer: "values" in reply ? [reply.values.buffer] : [] });
});

postMessage(WORKER_READY);
