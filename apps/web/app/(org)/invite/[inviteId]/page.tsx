import { db } from "@cap/database";
import {
	getCurrentUser,
	type userSelectProps,
} from "@cap/database/auth/session";
import {
	organizationInvites,
	organizationMembers,
	organizations,
	users,
} from "@cap/database/schema";
import { and, eq } from "drizzle-orm";
import type { Metadata } from "next";
import { notFound, redirect } from "next/navigation";
import { InviteAccept } from ".//InviteAccept";

type Props = {
	params: Promise<{ inviteId: string }>;
};

export async function generateMetadata(props: Props): Promise<Metadata> {
	const params = await props.params;
	const inviteId = params.inviteId;
	const invite = await getInviteDetails(inviteId);

	if (!invite) {
		return notFound();
	}

	return {
		title: `Join ${invite.organizationName} on Cap`,
		description: `You've been invited to join ${invite.organizationName} on Cap.`,
	};
}

async function getInviteDetails(inviteId: string) {
	const query = await db()
		.select({
			invite: organizationInvites,
			organizationName: organizations.name,
			inviterName: users.name,
		})
		.from(organizationInvites)
		.leftJoin(
			organizations,
			eq(organizationInvites.organizationId, organizations.id),
		)
		.leftJoin(users, eq(organizationInvites.invitedByUserId, users.id))
		.where(eq(organizationInvites.id, inviteId));

	return query[0];
}

async function isMember(
	organizationId: typeof organizationMembers.$inferSelect.organizationId,
	userId: typeof organizationMembers.$inferSelect.userId,
) {
	const [membership] = await db()
		.select({ id: organizationMembers.id })
		.from(organizationMembers)
		.where(
			and(
				eq(organizationMembers.organizationId, organizationId),
				eq(organizationMembers.userId, userId),
			),
		)
		.limit(1);
	return Boolean(membership);
}

export default async function InvitePage(props: Props) {
	const params = await props.params;
	const inviteId = params.inviteId;
	const user = await getCurrentUser();
	const inviteDetails = await getInviteDetails(inviteId);

	if (!inviteDetails) {
		return notFound();
	}

	// An SSO sign-in accepts the invite before it sends the person back here,
	// so an answered invite opens the dashboard for its new member.
	if (inviteDetails.invite.status !== "pending") {
		if (user && (await isMember(inviteDetails.invite.organizationId, user.id)))
			redirect("/dashboard");
		return notFound();
	}

	if (!inviteDetails.organizationName || !inviteDetails.inviterName) {
		return notFound();
	}

	return (
		<InviteAccept
			inviteId={inviteId}
			organizationName={inviteDetails.organizationName}
			inviterName={inviteDetails.inviterName}
			user={user as typeof userSelectProps | null}
		/>
	);
}
