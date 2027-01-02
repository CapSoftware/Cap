export function unsharedVideoIds<Id extends string>(
	owned: readonly Id[],
	shared: readonly Id[],
): Id[] {
	const existing = new Set(shared);
	return owned.filter((id) => !existing.has(id));
}
