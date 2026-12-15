// Messages between the live input and its worklet.

import type { Ring } from "./ring";

export const LIVE_PROCESSOR = "live-input";

export type WorkletRequest =
	| { type: "module"; id: number; bytes: ArrayBuffer }
	| { type: "program"; id: number; bytes: Uint8Array; ring: Ring };

export type WorkletReply =
	| { type: "ready"; id: number }
	| { type: "loaded"; id: number }
	| { type: "error"; id: number; message: string };
