import type { EditorType } from "$core";
import CodeIcon from "phosphor-svelte/lib/CodeIcon";
import FilesIcon from "phosphor-svelte/lib/FilesIcon";
import FilmStripIcon from "phosphor-svelte/lib/FilmStripIcon";
import MonitorPlayIcon from "phosphor-svelte/lib/MonitorPlayIcon";
import TreeStructureIcon from "phosphor-svelte/lib/TreeStructureIcon";
import type { Component } from "svelte";

export const EDITORS: Record<EditorType, { label: string; icon: Component<{ class?: string }> }> = {
	graph: { label: "Node graph", icon: TreeStructureIcon },
	preview: { label: "Preview", icon: MonitorPlayIcon },
	timeline: { label: "Timeline", icon: FilmStripIcon },
	assets: { label: "Assets", icon: FilesIcon },
	code: { label: "Code", icon: CodeIcon },
};
