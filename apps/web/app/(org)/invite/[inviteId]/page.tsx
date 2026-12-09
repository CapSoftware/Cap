import { db } from "@cap/database";
import {
	getCurrentUser,
	type userSelectProps,
} from "@cap/database/auth/session";
import {
	organizationInvites,
	organizations,
	users,
} from "@cap/database/schema";
import { eq } from "drizzle-orm";
import type { Metadata } from "next";
import { notFound } from "next/navigation";
import { cache } from "react";
import { InviteAccept } from "./InviteAccept";

type Props = {
	params: Promise<{ inviteId: string }>;
};

// Metadata and the page both read the invite; one query per request.
const getInviteDetails = cache(async (inviteId: string) => {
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
});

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

export default async function InvitePage(props: Props) {
	const params = await props.params;
	const inviteId = params.inviteId;
	const user = await getCurrentUser();
	const inviteDetails = await getInviteDetails(inviteId);

	if (!inviteDetails) {
		return notFound();
	}

	if (!inviteDetails.organizationName || !inviteDetails.inviterName) {
		return notFound();
	}

	const { status, expiresAt } = inviteDetails.invite;
	const isValid =
		status === "pending" && (!expiresAt || expiresAt.getTime() > Date.now());

	return (
		<InviteAccept
			inviteId={inviteId}
			organizationName={inviteDetails.organizationName}
			inviterName={inviteDetails.inviterName}
			isValid={isValid}
			user={user as typeof userSelectProps | null}
		/>
	);
}
