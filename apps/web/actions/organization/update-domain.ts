"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { organizations } from "@cap/database/schema";
import { userIsPro } from "@cap/utils";
import type { Organisation } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { requireOrganizationSettingsManager } from "./authorization";
import { canRegisterDomain, domainState, saveDomain } from "./domain-state";
import { addDomain } from "./domain-utils";
import { domainChanged, verifyCurrentDomain } from "./domain-verification";

export async function updateDomain(
	domain: string,
	organizationId: Organisation.OrganisationId,
	expectedRevision: string | null = null,
) {
	const user = await getCurrentUser();

	if (!user) {
		throw new Error("Unauthorized");
	}

	if (!userIsPro(user)) {
		throw new Error("User is not subscribed");
	}

	const normalizedDomain = domain.trim().toLowerCase();

	const [organization] = await db()
		.select()
		.from(organizations)
		.where(eq(organizations.id, organizationId));

	if (!organization) throw new Error("Organization not found");

	await requireOrganizationSettingsManager(user.id, organizationId);
	const expected = domainState(organization);
	if (expected.revision !== expectedRevision) return domainChanged;

	if (organization.customDomain !== null) {
		if (organization.customDomain !== normalizedDomain) return domainChanged;
		return verifyCurrentDomain(
			organizationId,
			normalizedDomain,
			expected.revision,
			Boolean(organization.domainVerified),
		);
	}

	if (!(await canRegisterDomain(organizationId, expected, normalizedDomain))) {
		return domainChanged;
	}

	try {
		const addDomainResponse = await addDomain(normalizedDomain);

		if (addDomainResponse.error) {
			throw new Error(addDomainResponse.error.message);
		}

		const attached = await db().transaction((tx) =>
			saveDomain(tx, organizationId, expected, normalizedDomain, false),
		);
		if (!attached) return domainChanged;

		const status = await verifyCurrentDomain(
			organizationId,
			normalizedDomain,
			attached.revision,
			false,
		);

		revalidatePath("/dashboard/settings/organization");

		return status;
	} catch (error) {
		if (error instanceof Error) {
			throw new Error(error.message);
		}
		throw new Error("Failed to update domain settings");
	}
}
