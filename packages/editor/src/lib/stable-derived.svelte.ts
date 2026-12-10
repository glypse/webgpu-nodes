/**
 * A derived value that keeps its previous reference while a recomputation
 * gives the same contents. Derivations that rebuild arrays, sets or objects
 * would otherwise look changed to everything that reads them, even when
 * nothing in them changed.
 */
export function stableDerived<T>(compute: () => T): () => T {
	let held: { value: T; key: string } | undefined;
	const value = $derived.by(() => {
		const next = compute();
		const key = contentKey(next);
		if (held?.key === key) return held.value;
		held = { value: next, key };
		return next;
	});
	return () => value;
}

function contentKey(value: unknown): string {
	if (value === undefined) return "undefined";
	return JSON.stringify(value, (_, v: unknown) => {
		if (v instanceof Set) return [...(v as Set<unknown>)].map(String).sort();
		// JSON writes a Map as `{}`, which would make every Map look unchanged.
		if (v instanceof Map) return Array.from(v as Map<unknown, unknown>);
		return v;
	});
}
