// The frameworks a component export can wrap its element in, from the core's table.

import type { FrameworkInfo } from "../generated/FrameworkInfo";
import { core } from "./init";

/** The frameworks a component export can wrap its element in, in the order to list them. */
export function exportFrameworks(): FrameworkInfo[] {
	return JSON.parse(core().exportFrameworks()) as FrameworkInfo[];
}
