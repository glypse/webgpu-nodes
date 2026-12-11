import type { ColorSpace, PlanNode, PropsSchema, ResourceDecl, UniformValue } from "$core";

import type { Timing } from "./core";

export type RendererKind = "webgpu" | "webgl2";

/** The render plan an export draws: its resources, passes and uniforms, as the core writes them. */
export type ExportedPlan = {
	resources: ResourceDecl[];
	passes: PlanNode[];
	uniforms: Record<string, UniformValue>;
};

/** An export's metadata, as `project.bin` holds it. */
export type ExportMeta = {
	/** The root's exposed inputs, each with the binding a player writes it through. */
	props: PropsSchema;
	/** The renderers the export was generated with, in no particular order. */
	renderers: readonly RendererKind[];
	/** The path of each asset the plan reads, by asset id, relative to `project.bin`. */
	assets: Readonly<Record<string, string>>;
	timing: Timing;
	colorSpace: ColorSpace;
};
