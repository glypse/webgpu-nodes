/** Region sizes are kept in whole words: a queue write takes a whole number of them. */
export function wordsOf(bytes: number): number {
	return Math.ceil(bytes / 4) * 4;
}

/** Below this many bytes a block buffer is never made smaller. */
const SHRINK_ABOVE = 16 * 1024;
/** A buffer this many times larger than an encode needs is made smaller. */
const SHRINK_RATIO = 4;

/**
 * The size a block buffer of `current` bytes takes for an encode of `needed`
 * bytes: larger when it doesn't fit (twice its size, or what's needed when that's
 * more), smaller when it's much too large, else as it is.
 */
export function regionCapacity(current: number, needed: number): number {
	if (needed > current) return Math.max(needed, current * 2);
	if (current > SHRINK_ABOVE && needed * SHRINK_RATIO < current) return needed * 2;
	return current;
}
