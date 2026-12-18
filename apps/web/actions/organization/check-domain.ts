"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { organizations } from "@cap/database/schema";
import type { Organisation } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { requireOrganizationSettingsManager } from "./authorization";
import { domainState } from "./domain-state";
import { domainChanged, verifyCurrentDomain } from "./domain-verification";

export async function checkOrganizationDomain(
	organizationId: Organisation.OrganisationId,
	expectedHost: string,
	expectedRevision: string | null = null,
) {
	const user = await getCurrentUser();

	if (!user || !organizationId) {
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
		return await verifyCurrentDomain(
			organizationId,
			organization.customDomain,
			expected.revision,
			Boolean(organization.domainVerified),
		);
	} catch (error) {
		if (error instanceof Error) {
			throw new Error(error.message);
		}
		throw new Error("Failed to check domain status");
	}
}
