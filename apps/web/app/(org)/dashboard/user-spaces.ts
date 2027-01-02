type Membership = { userId: string; organizationId: string; role: string };

export function selectUserSpaces<T extends { organizationId: string }>(
	spaces: readonly T[] | null,
	members: readonly Membership[] | undefined,
	userId: string,
) {
	if (!spaces) return { userSpaces: null, sharedSpaces: null };
	const organizations = new Set<string>();
	const shared = new Set<string>();
	for (const member of members ?? []) {
		if (member.userId !== userId) continue;
		organizations.add(member.organizationId);
		if (member.role === "member") shared.add(member.organizationId);
	}
	const userSpaces: T[] = [];
	const sharedSpaces: T[] = [];
	for (const space of spaces) {
		if (organizations.has(space.organizationId)) userSpaces.push(space);
		if (shared.has(space.organizationId)) sharedSpaces.push(space);
	}
	return { userSpaces, sharedSpaces };
}
