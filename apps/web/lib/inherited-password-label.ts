type Source = { id: string; name: string };
type Space = Source & { hasPassword?: boolean };

export function inheritedPasswordLabelFor(
	selected: ReadonlySet<string>,
	inherited: readonly Source[],
	shared: readonly Space[],
	available: readonly Space[],
) {
	const ids = new Set<string>();
	let firstName = "";
	function add(source: Source) {
		if (!selected.has(source.id)) return;
		if (ids.size === 0) firstName = source.name;
		ids.add(source.id);
	}
	for (const source of inherited) add(source);
	for (const spaces of [shared, available])
		for (const space of spaces) if (space.hasPassword) add(space);
	if (!ids.size) return null;
	return ids.size === 1
		? `Required by ${firstName}`
		: `Required by ${ids.size} spaces`;
}
