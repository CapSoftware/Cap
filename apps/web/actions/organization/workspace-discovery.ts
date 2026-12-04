"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { sendEmail } from "@cap/database/emails/config";
import { WorkspaceJoinRequest } from "@cap/database/emails/workspace-join-request";
import { nanoId } from "@cap/database/helpers";
import { enqueueLoopsSync } from "@cap/database/loops/queue";
import {
	organizationJoinRequests,
	organizationMembers,
	organizations,
	users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import type { Organisation, User } from "@cap/web-domain";
import { and, asc, eq, inArray, isNotNull, isNull } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { trackServerEvent } from "@/lib/server-analytics";
import { isTeamWorkDomain } from "@/lib/team-domain";
import {
	discoveryDomainOptions,
	provenViewerDomain,
	workspaceDiscoveryEnabled,
} from "@/lib/workspace-discovery";
import { requireOrganizationSettingsManager } from "./authorization";

type Transaction = Parameters<
	Parameters<ReturnType<typeof db>["transaction"]>[0]
>[0];

const affectedRows = (result: unknown) => {
	const header = Array.isArray(result) ? result[0] : result;
	return (header as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
};

async function requireUser() {
	const user = await getCurrentUser();
	if (!user) throw new Error("Unauthorized");
	return user;
}

async function lockOrganization(
	tx: Transaction,
	organizationId: Organisation.OrganisationId,
) {
	const [organization] = await tx
		.select({
			name: organizations.name,
			domain: organizations.discoveryDomain,
			autoApprove: organizations.discoveryAutoApprove,
			tombstoneAt: organizations.tombstoneAt,
		})
		.from(organizations)
		.where(eq(organizations.id, organizationId))
		.for("update")
		.limit(1);
	return organization && !organization.tombstoneAt ? organization : null;
}

async function addMemberWithoutSeat(
	tx: Transaction,
	organizationId: Organisation.OrganisationId,
	userId: User.UserId,
) {
	const [existing] = await tx
		.select({ id: organizationMembers.id })
		.from(organizationMembers)
		.where(
			and(
				eq(organizationMembers.organizationId, organizationId),
				eq(organizationMembers.userId, userId),
			),
		)
		.limit(1);
	if (existing) return false;
	await tx.insert(organizationMembers).values({
		id: nanoId(),
		organizationId,
		userId,
		role: "member",
		hasProSeat: false,
	});
	await enqueueLoopsSync(tx, userId, true);
	return true;
}

export type WorkspaceDiscoverySettings =
	| { available: false }
	| {
			available: true;
			domain: string | null;
			autoApprove: boolean;
			domainOptions: string[];
			requests: {
				id: string;
				name: string | null;
				email: string;
				createdAt: Date;
			}[];
	  };

export async function getWorkspaceDiscovery(
	organizationId: Organisation.OrganisationId,
): Promise<WorkspaceDiscoverySettings> {
	const user = await requireUser();
	if (!workspaceDiscoveryEnabled()) return { available: false };
	await requireOrganizationSettingsManager(user.id, organizationId);

	const [organization] = await db()
		.select({
			domain: organizations.discoveryDomain,
			autoApprove: organizations.discoveryAutoApprove,
		})
		.from(organizations)
		.where(
			and(
				eq(organizations.id, organizationId),
				isNull(organizations.tombstoneAt),
			),
		)
		.limit(1);
	if (!organization) return { available: false };

	const [domainOptions, requests] = await Promise.all([
		discoveryDomainOptions(user, organizationId),
		db()
			.select({
				id: organizationJoinRequests.id,
				name: users.name,
				email: users.email,
				createdAt: organizationJoinRequests.createdAt,
			})
			.from(organizationJoinRequests)
			.innerJoin(users, eq(users.id, organizationJoinRequests.userId))
			.where(
				and(
					eq(organizationJoinRequests.organizationId, organizationId),
					eq(organizationJoinRequests.status, "pending"),
				),
			)
			.orderBy(asc(organizationJoinRequests.createdAt))
			.limit(50),
	]);

	return {
		available: true,
		domain: organization.domain,
		autoApprove: organization.autoApprove,
		domainOptions:
			organization.domain && !domainOptions.includes(organization.domain)
				? [organization.domain, ...domainOptions]
				: domainOptions,
		requests,
	};
}

export async function updateWorkspaceDiscovery(input: {
	organizationId: Organisation.OrganisationId;
	domain: string | null;
	autoApprove: boolean;
}): Promise<{ ok: true } | { ok: false; reason: "unavailable" | "domain" }> {
	const user = await requireUser();
	if (!workspaceDiscoveryEnabled()) return { ok: false, reason: "unavailable" };
	const organizationId = input.organizationId;
	await requireOrganizationSettingsManager(user.id, organizationId);

	const domain =
		typeof input.domain === "string" && input.domain.trim()
			? input.domain.trim().toLowerCase()
			: null;
	const autoApprove = domain !== null && input.autoApprove === true;

	const allowedDomains = domain
		? await discoveryDomainOptions(user, organizationId)
		: [];

	const outcome = await db().transaction(async (tx) => {
		const current = await lockOrganization(tx, organizationId);
		if (!current) return "unavailable" as const;
		const domainChanged = current.domain !== domain;
		if (domain && domainChanged && !allowedDomains.includes(domain))
			return "domain" as const;
		if (domainChanged) {
			await tx
				.update(organizationJoinRequests)
				.set({
					status: "revoked",
					decidedByUserId: user.id,
					decidedAt: new Date(),
				})
				.where(
					and(
						eq(organizationJoinRequests.organizationId, organizationId),
						eq(organizationJoinRequests.status, "pending"),
					),
				);
		}
		await tx
			.update(organizations)
			.set({
				discoveryDomain: domain,
				discoveryAutoApprove: autoApprove,
				...(domainChanged
					? {
							discoveryEnabledByUserId: domain ? user.id : null,
							discoveryEnabledAt: domain ? new Date() : null,
						}
					: {}),
			})
			.where(eq(organizations.id, organizationId));
		return "updated" as const;
	});
	if (outcome !== "updated") return { ok: false, reason: outcome };

	trackServerEvent(user.id, "workspace_discovery_updated", {
		enabled: domain !== null,
		auto_approve: autoApprove,
	});
	revalidatePath("/dashboard/settings/organization/members");
	return { ok: true };
}

async function emailAdmins(
	organizationId: Organisation.OrganisationId,
	organizationName: string,
	requester: { name: string | null; email: string },
) {
	if (!serverEnv().CAP_WORKSPACE_DISCOVERY_EMAILS) return;
	const admins = await db()
		.select({ email: users.email })
		.from(organizationMembers)
		.innerJoin(users, eq(users.id, organizationMembers.userId))
		.where(
			and(
				eq(organizationMembers.organizationId, organizationId),
				inArray(organizationMembers.role, ["owner", "admin"]),
			),
		)
		.limit(20);
	const url = `${serverEnv().WEB_URL}/dashboard/settings/organization/members?organizationId=${encodeURIComponent(organizationId)}`;
	await Promise.allSettled(
		admins.map((admin) =>
			sendEmail({
				email: admin.email,
				subject: `${requester.name || requester.email} asked to join ${organizationName} on Cap`,
				react: WorkspaceJoinRequest({
					email: admin.email,
					url,
					organizationName,
					requesterName: requester.name ?? "",
					requesterEmail: requester.email,
				}),
			}),
		),
	);
}

export type RequestToJoinResult =
	| { ok: true; status: "pending" | "joined" }
	| { ok: false; reason: "unavailable" | "rate_limited" };

export async function requestToJoinWorkspace(
	organizationId: Organisation.OrganisationId,
): Promise<RequestToJoinResult> {
	const user = await requireUser();
	if (!workspaceDiscoveryEnabled()) return { ok: false, reason: "unavailable" };
	const domain = provenViewerDomain(user);
	if (!domain || typeof organizationId !== "string")
		return { ok: false, reason: "unavailable" };

	const [listed] = await db()
		.select({ id: organizations.id })
		.from(organizations)
		.where(
			and(
				eq(organizations.id, organizationId),
				eq(organizations.discoveryDomain, domain),
				isNull(organizations.tombstoneAt),
			),
		)
		.limit(1);
	if (!listed || !(await isTeamWorkDomain(domain)))
		return { ok: false, reason: "unavailable" };

	const limited = await Promise.all(
		[
			`workspace-join:user:${user.id}`,
			`workspace-join:organization:${organizationId}`,
		].map((key) =>
			isRateLimited(RATE_LIMIT_IDS.WORKSPACE_JOIN_REQUEST, { key }),
		),
	);
	if (limited.some(Boolean)) return { ok: false, reason: "rate_limited" };

	let organizationName = "";
	const outcome = await db().transaction(async (tx) => {
		const organization = await lockOrganization(tx, organizationId);
		if (!organization || organization.domain !== domain)
			return "unavailable" as const;
		organizationName = organization.name;

		const [member] = await tx
			.select({ id: organizationMembers.id })
			.from(organizationMembers)
			.where(
				and(
					eq(organizationMembers.organizationId, organizationId),
					eq(organizationMembers.userId, user.id),
				),
			)
			.limit(1);
		if (member) return "member" as const;

		const [existing] = await tx
			.select({
				id: organizationJoinRequests.id,
				status: organizationJoinRequests.status,
			})
			.from(organizationJoinRequests)
			.where(
				and(
					eq(organizationJoinRequests.organizationId, organizationId),
					eq(organizationJoinRequests.userId, user.id),
				),
			)
			.for("update")
			.limit(1);
		if (existing?.status === "declined" || existing?.status === "approved")
			return "unavailable" as const;
		if (existing?.status === "pending" && !organization.autoApprove)
			return "already_pending" as const;

		const requestId = existing?.id ?? nanoId();
		const decided = organization.autoApprove
			? { status: "approved" as const, decidedAt: new Date() }
			: { status: "pending" as const, decidedAt: null };
		if (existing) {
			await tx
				.update(organizationJoinRequests)
				.set({ ...decided, decidedByUserId: null })
				.where(eq(organizationJoinRequests.id, requestId));
		} else {
			await tx.insert(organizationJoinRequests).values({
				id: requestId,
				organizationId,
				userId: user.id,
				...decided,
			});
		}
		if (!organization.autoApprove) return "pending" as const;

		await addMemberWithoutSeat(tx, organizationId, user.id);
		await tx
			.update(users)
			.set({ activeOrganizationId: organizationId })
			.where(eq(users.id, user.id));
		return "joined" as const;
	});

	if (outcome === "unavailable") return { ok: false, reason: "unavailable" };
	if (outcome === "member" || outcome === "joined") {
		if (outcome === "joined") {
			trackServerEvent(user.id, "workspace_join_requested", { auto: true });
			revalidatePath("/dashboard", "layout");
		}
		return { ok: true, status: "joined" };
	}
	if (outcome === "pending") {
		trackServerEvent(user.id, "workspace_join_requested", { auto: false });
		await emailAdmins(organizationId, organizationName, {
			name: user.name,
			email: user.email,
		}).catch((error) => {
			console.error("[workspace-discovery] Could not email admins", {
				error: error instanceof Error ? error.message : String(error),
			});
		});
	}
	return { ok: true, status: "pending" };
}

export type DecideJoinRequestResult =
	| { ok: true; status: "approved" | "declined" | "revoked" }
	| { ok: false; reason: "unavailable" };

export async function decideJoinRequest(input: {
	requestId: string;
	decision: "approve" | "decline";
}): Promise<DecideJoinRequestResult> {
	const user = await requireUser();
	if (!workspaceDiscoveryEnabled()) return { ok: false, reason: "unavailable" };
	if (input.decision !== "approve" && input.decision !== "decline")
		return { ok: false, reason: "unavailable" };
	if (typeof input.requestId !== "string")
		return { ok: false, reason: "unavailable" };

	const [request] = await db()
		.select({
			organizationId: organizationJoinRequests.organizationId,
		})
		.from(organizationJoinRequests)
		.where(eq(organizationJoinRequests.id, input.requestId))
		.limit(1);
	if (!request) return { ok: false, reason: "unavailable" };
	await requireOrganizationSettingsManager(user.id, request.organizationId);

	const status = await db().transaction(async (tx) => {
		const organization = await lockOrganization(tx, request.organizationId);
		const [locked] = await tx
			.select({
				status: organizationJoinRequests.status,
				userId: organizationJoinRequests.userId,
				organizationId: organizationJoinRequests.organizationId,
			})
			.from(organizationJoinRequests)
			.where(eq(organizationJoinRequests.id, input.requestId))
			.for("update")
			.limit(1);
		if (!locked) return null;
		if (locked.status !== "pending") return locked.status;

		let next: "approved" | "declined" | "revoked" =
			input.decision === "approve" ? "approved" : "declined";
		if (next === "approved") {
			const [stillEligible] = organization?.domain
				? await tx
						.select({ id: users.id })
						.from(users)
						.where(
							and(
								eq(users.id, locked.userId),
								isNotNull(users.emailVerified),
								eq(users.emailDomain, organization.domain),
							),
						)
						.limit(1)
				: [];
			if (!stillEligible) next = "revoked";
		}

		const updated = await tx
			.update(organizationJoinRequests)
			.set({ status: next, decidedByUserId: user.id, decidedAt: new Date() })
			.where(
				and(
					eq(organizationJoinRequests.id, input.requestId),
					eq(organizationJoinRequests.status, "pending"),
				),
			);
		if (affectedRows(updated) !== 1) return null;
		if (next === "approved")
			await addMemberWithoutSeat(tx, locked.organizationId, locked.userId);
		return next;
	});

	if (!status) return { ok: false, reason: "unavailable" };
	trackServerEvent(user.id, "workspace_join_decided", { decision: status });
	revalidatePath("/dashboard/settings/organization/members");
	return { ok: true, status };
}
