import type { Requirement } from "$core";

/** What a requirement a target lacks means, a sentence for a report. */
export function requirementText(requirement: Requirement): string {
	switch (requirement.kind) {
		case "colorTargets":
			return `A pass writes ${String(requirement.count)} colour targets, more than WebGL 2 draws into at once.`;
		case "wgslBuiltin":
			return `Custom WGSL calls ${requirement.name}, which WebGL 2's shading language doesn't have.`;
		case "textureSamplers":
			return "Custom WGSL samples one texture with two samplers, which WebGL 2's shading language can't express.";
		case "editorOnly":
			return "A developer node runs only in the editor.";
		case "compute":
			return "The project draws with compute passes, which need the player's compute tier.";
		case "cpuTier":
			return "The project runs nodes on the CPU, which needs the player's CPU tier.";
		case "audio":
			return "The project reads audio, which exports don't carry yet.";
	}
}
