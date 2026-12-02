import type { NodeCategory } from "../types/descriptors";
import type { AddMenuEntry, MenuSection, SearchResult } from "../wasm/wire";

/** Category headings, in menu order. */
export const CATEGORY_LABELS: Record<NodeCategory, string> = {
	input: "Input",
	math: "Math",
	vector: "Vector",
	logic: "Logic",
	integer: "Integer",
	converter: "Converter",
	zone: "Zones",
	color: "Color",
	texture: "Texture",
	misc: "Miscellaneous",
	layout: "Layout",
};

/** `entries` in their sections, from `depth` on in their `section` path. */
function sectionsOf(entries: readonly AddMenuEntry[], depth: number): MenuSection[] {
	const names = [...new Set(entries.flatMap((e) => e.section?.[depth] ?? []))];
	return names.map((name) => {
		const inside = entries.filter((e) => e.section?.[depth] === name);
		return {
			name,
			entries: inside.filter((e) => (e.section?.length ?? 0) === depth + 1),
			sections: sectionsOf(inside, depth + 1),
		};
	});
}

/** Entries grouped under their heading, then in their sections, keeping order. */
export function groupByHeading(
	entries: readonly AddMenuEntry[],
): { heading: string; entries: AddMenuEntry[]; sections: MenuSection[] }[] {
	const headings = [...new Set(entries.map((e) => e.heading))];
	return headings.map((heading) => {
		const under = entries.filter((e) => e.heading === heading);
		return {
			heading,
			entries: under.filter((e) => !e.section?.length),
			sections: sectionsOf(under, 0),
		};
	});
}

/** `text` in parts, each matched by `ranges` ([start, end) offset pairs) or not. */
export function highlightParts(
	text: string,
	ranges: readonly number[],
): { text: string; matched: boolean }[] {
	const parts: { text: string; matched: boolean }[] = [];
	let at = 0;
	for (let i = 0; i + 1 < ranges.length; i += 2) {
		const start = ranges[i] ?? 0;
		const end = ranges[i + 1] ?? 0;
		if (start > at) parts.push({ text: text.slice(at, start), matched: false });
		if (end > start) parts.push({ text: text.slice(start, end), matched: true });
		at = Math.max(at, end);
	}
	if (at < text.length) parts.push({ text: text.slice(at), matched: false });
	return parts;
}

/**
 * Search results in their search sections: the main results first, then
 * each section's, flattened, keeping the results' order within each.
 */
export function groupResults(
	results: readonly SearchResult[],
): { section?: string; results: SearchResult[] }[] {
	const sections = [undefined, ...new Set(results.flatMap((r) => r.entry.searchSection ?? []))];
	return sections.flatMap((section) => {
		const inside = results.filter((r) => r.entry.searchSection === section);
		if (inside.length === 0) return [];
		return [section === undefined ? { results: inside } : { section, results: inside }];
	});
}
