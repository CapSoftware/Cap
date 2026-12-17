import { db } from "@cap/database";
import type { Organisation } from "@cap/web-domain";
import { ownsDomain, saveDomain } from "./domain-state";
import { checkDomainStatus } from "./domain-utils";

export const domainChanged = { stale: true } as const;

export async function verifyCurrentDomain(
	id: Organisation.OrganisationId,
	host: string,
	revision: string | null,
	wasVerified: boolean,
) {
	const expected = { host, revision };
	const current = () => ownsDomain(id, expected);
	const status = await checkDomainStatus(host, current);
	if (status.status?.name && status.status.name !== host) return domainChanged;
	if (
		status.error ||
		typeof status.verified !== "boolean" ||
		status.verified === wasVerified
	) {
		if (!(await current())) return domainChanged;
	} else if (
		!(await db().transaction((tx) =>
			saveDomain(tx, id, expected, host, status.verified),
		))
	) {
		return domainChanged;
	}
	return status;
}
