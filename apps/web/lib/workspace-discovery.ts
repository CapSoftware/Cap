import "server-only";

import { db } from "@cap/database";
import {
	getRegisteredSsoOrganization,
	getWorkOS,
	normalizeSsoDomain,
} from "@cap/database/auth/sso";
import { workEmailDomain } from "@cap/database/public-email-domains";
import {
	organizationJoinRequests,
	organizationMembers,
	organizations,
	type users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { ImageUploads } from "@cap/web-backend";
import type { ImageUpload, Organisation } from "@cap/web-domain";
import { and, eq, isNull, notInArray, or, sql } from "drizzle-orm";
import { Effect } from "effect";
import { runPromise } from "@/lib/server";
import { isTeamWorkDomain } from "@/lib/team-domain";
import { viewerTeamDomain } from "@/lib/team-path";

type DiscoveryUser = Pick<
	typeof users.$inferSelect,
	"id" | "email" | "emailDomain" | "emailVerified"
>;

export type DiscoverableWorkspace = {
	id: Organisation.OrganisationId;
	name: string;
	iconUrl: string | null;
	domain: string;
	requested: boolean;
};

export const workspaceDiscoveryEnabled = () =>
	serverEnv().CAP_WORKSPACE_DISCOVERY;

export function provenViewerDomain(user: DiscoveryUser) {
	if (!user.emailVerified) return null;
	const domain = viewerTeamDomain(user);
	return domain && workEmailDomain(domain) ? domain : null;
}

async function ssoVerifiedDomains(organizationId: Organisation.OrganisationId) {
	try {
		const organization = await getRegisteredSsoOrganization(organizationId);
		if (!organization.workosOrganizationId) return [];
		const workosOrganization = await getWorkOS().organizations.getOrganization(
			organization.workosOrganizationId,
		);
		return workosOrganization.domains
			.filter((entry) => entry.state === "verified")
			.map((entry) => normalizeSsoDomain(entry.domain))
			.filter((domain): domain is string => Boolean(domain));
	} catch {
		return [];
	}
}

export async function discoveryDomainOptions(
	user: DiscoveryUser,
	organizationId: Organisation.OrganisationId,
) {
	const candidates = new Set<string>();
	const own = provenViewerDomain(user);
	if (own) candidates.add(own);
	for (const domain of await ssoVerifiedDomains(organizationId))
		candidates.add(domain);
	const allowed: string[] = [];
	for (const domain of candidates) {
		if (await isTeamWorkDomain(domain)) allowed.push(domain);
	}
	return allowed;
}

async function resolveIcon(iconUrl: ImageUpload.ImageUrlOrKey | null) {
	if (!iconUrl) return null;
	try {
		return await Effect.gen(function* () {
			const imageUploads = yield* ImageUploads;
			return yield* imageUploads.resolveImageUrl(iconUrl);
		}).pipe(runPromise);
	} catch {
		return null;
	}
}

export async function findDiscoverableWorkspaces(
	user: DiscoveryUser,
): Promise<DiscoverableWorkspace[]> {
	if (!workspaceDiscoveryEnabled()) return [];
	const domain = provenViewerDomain(user);
	if (!domain) return [];

	const rows = await db()
		.select({
			id: organizations.id,
			name: organizations.name,
			iconUrl: organizations.iconUrl,
			requestStatus: organizationJoinRequests.status,
		})
		.from(organizations)
		.leftJoin(
			organizationJoinRequests,
			and(
				eq(organizationJoinRequests.organizationId, organizations.id),
				eq(organizationJoinRequests.userId, user.id),
			),
		)
		.where(
			and(
				eq(organizations.discoveryDomain, domain),
				isNull(organizations.tombstoneAt),
				or(
					isNull(organizationJoinRequests.status),
					notInArray(organizationJoinRequests.status, ["declined", "approved"]),
				),
				sql`NOT EXISTS (SELECT 1 FROM ${organizationMembers} WHERE ${organizationMembers.organizationId} = ${organizations.id} AND ${organizationMembers.userId} = ${user.id})`,
			),
		)
		.limit(5);

	if (rows.length === 0) return [];
	if (!(await isTeamWorkDomain(domain))) return [];

	return Promise.all(
		rows.map(async (row) => ({
			id: row.id,
			name: row.name,
			iconUrl: await resolveIcon(row.iconUrl),
			domain,
			requested: row.requestStatus === "pending",
		})),
	);
}
