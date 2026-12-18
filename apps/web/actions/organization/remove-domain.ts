"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { organizations } from "@cap/database/schema";
import type { Organisation } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { requireOrganizationSettingsManager } from "./authorization";
import { domainState, ownsDomain, saveDomain } from "./domain-state";
import { domainChanged } from "./domain-verification";

export async function removeOrganizationDomain(
	organizationId: Organisation.OrganisationId,
	expectedHost: string,
	expectedRevision: string | null = null,
) {
	const user = await getCurrentUser();

	if (!user) {
		throw new Error("Unauthorized");
	}

	const [organization] = await db()
		.select()
		.from(organizations)
		.where(eq(organizations.id, organizationId));

	if (!organization) throw new Error("Organization not found");

	await requireOrganizationSettingsManager(user.id, organizationId);
	const expected = domainState(organization);
	if (expected.revision !== expectedRevision) return domainChanged;

	if (
		!organization.customDomain ||
		organization.customDomain !== expectedHost
	) {
		return domainChanged;
	}

	try {
		if (!(await ownsDomain(organizationId, expected))) return domainChanged;
		const response = await fetch(
			`https://api.vercel.com/v9/projects/${
				process.env.VERCEL_PROJECT_ID
			}/domains/${organization.customDomain.toLowerCase()}?teamId=${
				process.env.VERCEL_TEAM_ID
			}`,
			{
				method: "DELETE",
				headers: {
					Authorization: `Bearer ${process.env.VERCEL_AUTH_TOKEN}`,
				},
			},
		);
		if (!response.ok && response.status !== 404) {
			throw new Error("Failed to remove domain from hosting provider");
		}

		const removed = await db().transaction((tx) =>
			saveDomain(tx, organizationId, expected, null, false),
		);
		if (!removed) return domainChanged;

		revalidatePath("/dashboard/settings/organization");

		return { success: true, revision: removed.revision };
	} catch (error) {
		if (error instanceof Error) {
			throw new Error(error.message);
		}
		throw new Error("Failed to remove domain");
	}
}
