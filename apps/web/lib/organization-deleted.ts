import { db } from "@cap/database";
import { organizations } from "@cap/database/schema";
import type { Organisation } from "@cap/web-domain";
import { eq } from "drizzle-orm";

export async function isOrganizationDeleted(
	organizationId: Organisation.OrganisationId,
): Promise<boolean> {
	const [organization] = await db()
		.select({ tombstoneAt: organizations.tombstoneAt })
		.from(organizations)
		.where(eq(organizations.id, organizationId))
		.limit(1);
	return !organization || organization.tombstoneAt !== null;
}
