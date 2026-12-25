"use server";

import { db } from "@cap/database";
import { isEmailShape } from "@cap/database/auth/domain-utils";
import { getCurrentUser } from "@cap/database/auth/session";
import { sendEmail } from "@cap/database/emails/config";
import { OrganizationInvite } from "@cap/database/emails/organization-invite";
import { nanoId } from "@cap/database/helpers";
import {
	organizationInvites,
	organizationMembers,
	organizations,
	users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import type { Organisation } from "@cap/web-domain";
import { and, eq, inArray } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { provisionOrganizationInvitee } from "@/lib/organization-provisioning";
import {
	type AssignableOrganizationRole,
	normalizeAssignableOrganizationRole,
} from "@/lib/permissions/roles";
import { sharesInviterCompanyDomain } from "@/lib/public-email-domains";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { requireOrganizationSettingsManager } from "./authorization";

type OrganizationInviteInput = {
	email: string;
	role?: string | null;
};

export async function sendOrganizationInvites(
	inviteInputs: string[] | OrganizationInviteInput[],
	organizationId: Organisation.OrganisationId,
	roleInput = "member",
	options: { sendEmailNotifications?: boolean } = {},
) {
	const user = await getCurrentUser();

	if (!user) {
		throw new Error("Unauthorized");
	}

	const role = normalizeAssignableOrganizationRole(roleInput);
	if (!role) {
		throw new Error("Invalid organization role");
	}

	const [organization] = await db()
		.select()
		.from(organizations)
		.where(eq(organizations.id, organizationId));

	if (!organization) {
		throw new Error("Organization not found");
	}

	await requireOrganizationSettingsManager(user.id, organizationId);

	const MAX_INVITES = 50;
	if (inviteInputs.length > MAX_INVITES) {
		throw new Error(`Cannot send more than ${MAX_INVITES} invites at once`);
	}

	const inviteMap = new Map<string, AssignableOrganizationRole>();

	for (const inviteInput of inviteInputs) {
		const email =
			typeof inviteInput === "string" ? inviteInput : inviteInput.email;
		const normalizedEmail = email.trim().toLowerCase();
		if (!isEmailShape(normalizedEmail)) continue;

		const inviteRole =
			typeof inviteInput === "string" || !inviteInput.role
				? role
				: normalizeAssignableOrganizationRole(inviteInput.role);

		if (!inviteRole) {
			throw new Error("Invalid organization role");
		}

		inviteMap.set(normalizedEmail, inviteRole);
	}

	const validInvites = Array.from(inviteMap, ([email, inviteRole]) => ({
		email,
		role: inviteRole,
	}));
	const validEmails = validInvites.map((invite) => invite.email);

	if (validEmails.length === 0) {
		return {
			success: true,
			failedEmails: [] as string[],
			skippedEmails: [] as string[],
			pendingEmails: [] as string[],
			addedEmails: [] as string[],
			sentEmails: [] as string[],
		};
	}

	const assertInviteLimit = async () => {
		const inviteLimitKeys = [
			`organization-invite:organization:${organizationId}`,
			`organization-invite:user:${user.id}`,
		];
		const inviteLimitResults = await Promise.all(
			inviteLimitKeys.map((key) =>
				isRateLimited(RATE_LIMIT_IDS.ORGANIZATION_INVITE, { key }),
			),
		);
		if (inviteLimitResults.some(Boolean)) {
			throw new Error("Too many invites sent. Please try again later.");
		}
	};

	const sendEmailNotifications = options.sendEmailNotifications !== false;
	if (!sendEmailNotifications) await assertInviteLimit();

	const directInvites = sendEmailNotifications
		? []
		: validInvites.filter((invite) =>
				sharesInviterCompanyDomain(user.email, invite.email),
			);
	const recordInvites = validInvites.filter(
		(invite) => !directInvites.includes(invite),
	);
	const recordEmails = recordInvites.map((invite) => invite.email);

	// One at a time, so each add sees the seats the previous one took.
	const provisionResults: PromiseSettledResult<
		Awaited<ReturnType<typeof provisionOrganizationInvitee>>
	>[] = [];
	for (const invite of directInvites) {
		try {
			provisionResults.push({
				status: "fulfilled",
				value: await provisionOrganizationInvitee({
					organizationId,
					email: invite.email,
					invitedByUserId: user.id,
					role: invite.role,
				}),
			});
		} catch (reason) {
			provisionResults.push({ status: "rejected", reason });
		}
	}

	let alreadyInvitedEmails = new Set<string>();
	let alreadyMemberEmails = new Set<string>();
	const findNewInvites = async (
		database: Pick<ReturnType<typeof db>, "select">,
	) => {
		const [existingInvites, existingMembers] = await Promise.all([
			database
				.select({ invitedEmail: organizationInvites.invitedEmail })
				.from(organizationInvites)
				.where(
					and(
						eq(organizationInvites.organizationId, organizationId),
						inArray(organizationInvites.invitedEmail, recordEmails),
						eq(organizationInvites.status, "pending"),
					),
				),
			database
				.select({ email: users.email })
				.from(organizationMembers)
				.innerJoin(users, eq(organizationMembers.userId, users.id))
				.where(
					and(
						eq(organizationMembers.organizationId, organizationId),
						inArray(users.email, recordEmails),
					),
				),
		]);

		const existingInviteEmails = new Set(
			existingInvites.map((i) => i.invitedEmail.toLowerCase()),
		);

		const existingMemberEmails = new Set(
			existingMembers.map((m) => m.email.toLowerCase()),
		);
		alreadyInvitedEmails = existingInviteEmails;
		alreadyMemberEmails = existingMemberEmails;

		return recordInvites.filter(
			(invite) =>
				!existingInviteEmails.has(invite.email) &&
				!existingMemberEmails.has(invite.email),
		);
	};

	const hasNewInvites =
		recordInvites.length > 0 && (await findNewInvites(db())).length > 0;
	if (hasNewInvites && sendEmailNotifications) await assertInviteLimit();

	const inviteRecords = await db().transaction(async (tx) => {
		if (!hasNewInvites) return [];
		// One call at a time per organization, so the next one sees these invites.
		await tx
			.select({ id: organizations.id })
			.from(organizations)
			.where(eq(organizations.id, organizationId))
			.for("update");

		const records = (await findNewInvites(tx)).map((invite) => ({
			id: nanoId(),
			email: invite.email,
			role: invite.role,
		}));

		if (records.length > 0) {
			await tx.insert(organizationInvites).values(
				records.map((r) => ({
					id: r.id,
					organizationId: organizationId,
					invitedEmail: r.email,
					invitedByUserId: user.id,
					role: r.role,
				})),
			);
		}

		return records;
	});

	if (!sendEmailNotifications) {
		const failedEmails = directInvites
			.filter((_, index) => provisionResults[index]?.status === "rejected")
			.map((invite) => invite.email);

		revalidatePath("/dashboard/settings/organization");

		return {
			success: true,
			failedEmails,
			skippedEmails: [] as string[],
			pendingEmails: recordEmails.filter(
				(email) => !alreadyMemberEmails.has(email),
			),
			addedEmails: directInvites
				.filter((_, index) => {
					const result = provisionResults[index];
					return result?.status === "fulfilled" && result.value.memberCreated;
				})
				.map((invite) => invite.email),
			sentEmails: [] as string[],
		};
	}

	const emailResults = await Promise.allSettled(
		inviteRecords.map((record) => {
			const inviteUrl = `${serverEnv().WEB_URL}/invite/${record.id}`;
			return sendEmail({
				email: record.email,
				subject: `Invitation to join ${organization.name} on Cap`,
				react: OrganizationInvite({
					email: record.email,
					url: inviteUrl,
					organizationName: organization.name,
				}),
			});
		}),
	);

	const failedInvites = inviteRecords.filter((_, i) => {
		const result = emailResults[i];
		if (!result || result.status === "rejected") return true;
		const error = result.value?.error;
		return Boolean(error && error.name !== "email_not_configured");
	});
	const failedEmails = failedInvites.map((r) => r.email);
	const skippedEmails = inviteRecords
		.filter((_, i) => {
			const result = emailResults[i];
			return (
				result?.status === "fulfilled" &&
				result.value?.error?.name === "email_not_configured"
			);
		})
		.map((record) => record.email);

	if (failedInvites.length > 0) {
		try {
			await db()
				.delete(organizationInvites)
				.where(
					inArray(
						organizationInvites.id,
						failedInvites.map((r) => r.id),
					),
				);
		} catch (cleanupError) {
			console.error(
				"Failed to clean up invite records after email delivery failure:",
				{
					failedInviteIds: failedInvites.map((r) => r.id),
					failedEmails,
					error: cleanupError,
				},
			);
		}
	}

	revalidatePath("/dashboard/settings/organization");

	return {
		success: true,
		failedEmails,
		skippedEmails,
		pendingEmails: recordEmails.filter(
			(email) =>
				alreadyInvitedEmails.has(email) && !alreadyMemberEmails.has(email),
		),
		addedEmails: [] as string[],
		sentEmails: inviteRecords
			.map((record) => record.email)
			.filter(
				(email) =>
					!failedEmails.includes(email) && !skippedEmails.includes(email),
			),
	};
}
