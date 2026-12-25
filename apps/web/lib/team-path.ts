import "server-only";

import { db } from "@cap/database";
import { PERSONAL_ORGANIZATION_NAME } from "@cap/database/organization-pointer";
import {
	organizationInvites,
	organizationMembers,
	organizations,
	users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import type { Organisation, User } from "@cap/web-domain";
import {
	and,
	count,
	eq,
	inArray,
	isNotNull,
	isNull,
	ne,
	or,
	sql,
} from "drizzle-orm";
import { alias } from "drizzle-orm/mysql-core";
import { storedEmailDomain, workEmailDomain } from "@/lib/public-email-domains";
import { isTeamWorkDomain } from "@/lib/team-domain";

export const TEAM_PATH_MIN_OTHER_USERS = 3;
export const TEAM_PATH_SNOOZE_MS = 90 * 24 * 60 * 60 * 1000;
export const TEAM_PATH_COUNT_LIMIT = 100;

const PRO_SUBSCRIPTION_STATUSES = [
	"active",
	"trialing",
	"complete",
	"paid",
	"past_due",
];

type TeamPathUser = Pick<
	typeof users.$inferSelect,
	| "id"
	| "email"
	| "emailDomain"
	| "emailVerified"
	| "preferences"
	| "activeOrganizationId"
	| "stripeSubscriptionStatus"
	| "thirdPartyStripeSubscriptionId"
>;

export type TeamPathOffer = {
	domain: string;
	people: string;
	workspaceName: string;
};

export type TeamPathTarget = TeamPathOffer & {
	organizationId: Organisation.OrganisationId;
	organizationName: string;
};

export function teamPathSnoozed(
	preferences: TeamPathUser["preferences"],
	now = Date.now(),
) {
	const dismissedAt = preferences?.teamPathDismissedAt;
	if (typeof dismissedAt !== "string") return false;
	const dismissed = Date.parse(dismissedAt);
	return Number.isFinite(dismissed) && now - dismissed < TEAM_PATH_SNOOZE_MS;
}

export function coarsePeopleCount(total: number) {
	if (total >= 100) return "100+";
	if (total >= 50) return "50+";
	if (total >= 10) return "10+";
	return String(total);
}

export function suggestedWorkspaceName(
	organizationName: string,
	domain: string,
) {
	const current = organizationName.trim();
	if (current && current !== PERSONAL_ORGANIZATION_NAME) return current;
	const label = domain.split(".")[0] ?? "";
	return label ? label.charAt(0).toUpperCase() + label.slice(1) : current;
}

export function viewerTeamDomain(
	user: Pick<TeamPathUser, "email" | "emailDomain">,
) {
	const domain = user.emailDomain;
	if (!domain || domain !== storedEmailDomain(user.email)) return null;
	return domain;
}

async function countOtherProvenUsers(domain: string, userId: User.UserId) {
	const domainUsers = db()
		.select({ one: sql`1`.as("one") })
		.from(users)
		.where(
			and(
				eq(users.emailDomain, domain),
				isNotNull(users.emailVerified),
				ne(users.id, userId),
			),
		)
		.limit(TEAM_PATH_COUNT_LIMIT)
		.as("domain_users");
	const [row] = await db().select({ total: count() }).from(domainUsers);
	return Number(row?.total ?? 0);
}

export async function findProWorkspaceForDomain(
	domain: string,
	viewerId: User.UserId,
) {
	const manager = alias(users, "domain_manager");
	const owner = alias(users, "workspace_owner");
	const [workspace] = await db()
		.select({ id: organizations.id })
		.from(manager)
		.innerJoin(organizationMembers, eq(organizationMembers.userId, manager.id))
		.innerJoin(
			organizations,
			eq(organizations.id, organizationMembers.organizationId),
		)
		.innerJoin(owner, eq(owner.id, organizations.ownerId))
		.where(
			and(
				eq(manager.emailDomain, domain),
				isNotNull(manager.emailVerified),
				ne(manager.id, viewerId),
				isNull(organizations.tombstoneAt),
				or(
					inArray(organizationMembers.role, ["owner", "admin"]),
					eq(organizations.ownerId, manager.id),
				),
				or(
					inArray(owner.stripeSubscriptionStatus, PRO_SUBSCRIPTION_STATUSES),
					isNotNull(owner.thirdPartyStripeSubscriptionId),
					sql`EXISTS (SELECT 1 FROM ${organizationMembers} AS pro_seat WHERE pro_seat.organizationId = ${organizations.id} AND pro_seat.hasProSeat = TRUE)`,
				),
			),
		)
		.limit(1);
	return workspace?.id ?? null;
}

async function soloWorkspace(user: TeamPathUser) {
	const memberships = await db()
		.select({
			organizationId: organizationMembers.organizationId,
			hasProSeat: organizationMembers.hasProSeat,
			ownerId: organizations.ownerId,
			name: organizations.name,
		})
		.from(organizationMembers)
		.innerJoin(
			organizations,
			eq(organizations.id, organizationMembers.organizationId),
		)
		.where(
			and(
				eq(organizationMembers.userId, user.id),
				isNull(organizations.tombstoneAt),
			),
		)
		.limit(50);

	if (memberships.length === 0) return null;
	if (memberships.some((membership) => membership.hasProSeat)) return null;

	const organizationIds = memberships.map(
		(membership) => membership.organizationId,
	);
	const [otherMember] = await db()
		.select({ id: organizationMembers.id })
		.from(organizationMembers)
		.where(
			and(
				inArray(organizationMembers.organizationId, organizationIds),
				ne(organizationMembers.userId, user.id),
			),
		)
		.limit(1);
	if (otherMember) return null;

	const owned = memberships.filter(
		(membership) => membership.ownerId === user.id,
	);
	const target =
		owned.find(
			(membership) => membership.organizationId === user.activeOrganizationId,
		) ?? owned[0];
	if (!target) return null;

	const [pendingInvite] = await db()
		.select({ id: organizationInvites.id })
		.from(organizationInvites)
		.where(
			and(
				eq(organizationInvites.organizationId, target.organizationId),
				eq(organizationInvites.status, "pending"),
			),
		)
		.limit(1);
	if (pendingInvite) return null;

	return { organizationId: target.organizationId, name: target.name };
}

export async function findTeamPathTarget(
	user: TeamPathUser,
	now = Date.now(),
): Promise<TeamPathTarget | null> {
	if (!serverEnv().CAP_TEAM_PATH_CARD) return null;
	if (userIsPro(user)) return null;
	if (!user.emailVerified) return null;
	if (teamPathSnoozed(user.preferences, now)) return null;

	const domain = viewerTeamDomain(user);
	if (!domain || !workEmailDomain(domain)) return null;

	const otherUsers = await countOtherProvenUsers(domain, user.id);
	if (otherUsers < TEAM_PATH_MIN_OTHER_USERS) return null;

	if (!(await isTeamWorkDomain(domain))) return null;

	const workspace = await soloWorkspace(user);
	if (!workspace) return null;

	if (await findProWorkspaceForDomain(domain, user.id)) return null;

	return {
		domain,
		people: coarsePeopleCount(otherUsers),
		workspaceName: suggestedWorkspaceName(workspace.name, domain),
		organizationId: workspace.organizationId,
		organizationName: workspace.name,
	};
}

export async function findTeamPathOffer(
	user: TeamPathUser,
): Promise<TeamPathOffer | null> {
	try {
		const target = await findTeamPathTarget(user);
		if (!target) return null;
		return {
			domain: target.domain,
			people: target.people,
			workspaceName: target.workspaceName,
		};
	} catch (error) {
		console.error("[team-path] Could not decide on the workspace card", {
			error: error instanceof Error ? error.message : String(error),
		});
		return null;
	}
}
