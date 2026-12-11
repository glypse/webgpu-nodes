// The render plan the editor's core makes: its shapes from `plan.ts`, with the
// WASM handles the core keeps. The player's types never reach this file.

import type { FrameProgram, PlayerCore as PlayerHandle } from "../../wasm/core_wasm.js";
import type { PlanNode, ResourceDecl, UniformValue } from "./plan";

/**
 * `frame` and `player` are handles that stay in the core: the frame program,
 * and the player that records the plan's frames (a plan's own, which the
 * caller frees).
 */
export type RenderPlan = {
	resources: ResourceDecl[];
	passes: PlanNode[];
	uniforms: Record<string, UniformValue>;
	frame: FrameProgram;
	player: PlayerHandle;
};

export type { FrameProgram, PlayerHandle };
