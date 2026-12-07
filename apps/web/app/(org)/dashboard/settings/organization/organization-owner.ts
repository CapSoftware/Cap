import type { Organization } from "../../dashboard-data";

export function organizationOwnerName(
	organization: Organization | null | undefined,
) {
	const ownerId = organization?.organization.ownerId;
	const owner = organization?.members.find(
		(member) => member.userId === ownerId,
	)?.user;
	const name = [owner?.name, owner?.lastName].filter(Boolean).join(" ").trim();
	return name || null;
}
