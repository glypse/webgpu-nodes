/** What the analysis worker says once it listens: it loads the core first. */
export const ANALYSIS_WORKER_READY = "ready";

/** One audio file to analyse, by its asset id. */
export type AnalysisFile = { id: string; mime: string; bytes: Uint8Array<ArrayBuffer> };

export type AnalysisRequest = {
	/** Which analysis this is: the latest one wins. */
	id: number;
	project: string;
	files: AnalysisFile[];
};

export type AnalysisReply =
	{ id: number; bytes: Uint8Array<ArrayBuffer> } | { id: number; error: string };
