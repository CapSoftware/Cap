"use server";

import { db } from "@cap/database";
import { isEmailShape } from "@cap/database/auth/domain-utils";
import { getCurrentUser } from "@cap/database/auth/session";
import { users } from "@cap/database/schema";
import { eq, sql } from "drizzle-orm";
import { trackServerEvent } from "@/lib/server-analytics";
import { findTeamPathTarget } from "@/lib/team-path";
import { userPreferencesObject } from "@/lib/user-preferences-sql";
import { sendOrganizationInvites } from "./send-invites";
import { updateOrganizationDetails } from "./update-details";

const MAX_WORKSPACE_NAME_LENGTH = 100;
const MAX_CARD_INVITES = 20;

export type StartTeamWorkspaceResult =
	| {
			ok: true;
			invited: string[];
			failed: string[];
			notEmailed: string[];
	  }
	| {
			ok: false;
			reason: "unavailable" | "invalid" | "error";
			message?: string;
	  };

export async function dismissTeamPathCard() {
	const user = await getCurrentUser();
	if (!user) throw new Error("Unauthorized");
	await db()
		.update(users)
		.set({
			preferences: sql`JSON_SET(${userPreferencesObject()}, '$.teamPathDismissedAt', ${new Date().toISOString()})`,
		})
		.where(eq(users.id, user.id));
	trackServerEvent(user.id, "team_path_dismissed");
}

export async function startTeamWorkspace(input: {
	workspaceName: unknown;
	emails: unknown;
}): Promise<StartTeamWorkspaceResult> {
	const user = await getCurrentUser();
	if (!user) throw new Error("Unauthorized");

	const workspaceName =
		typeof input.workspaceName === "string" ? input.workspaceName.trim() : "";
	if (!workspaceName || workspaceName.length > MAX_WORKSPACE_NAME_LENGTH) {
		return { ok: false, reason: "invalid" };
	}

	const emails = Array.isArray(input.emails)
		? Array.from(
				new Set(
					input.emails
						.filter((email): email is string => typeof email === "string")
						.map((email) => email.trim().toLowerCase())
						.filter(
							(email) =>
								isEmailShape(email) && email !== user.email.toLowerCase(),
						),
				),
			)
		: [];
	if (emails.length === 0 || emails.length > MAX_CARD_INVITES) {
		return { ok: false, reason: "invalid" };
	}

	const target = await findTeamPathTarget(user);
	if (!target) return { ok: false, reason: "unavailable" };

	try {
		const renamed = workspaceName !== target.organizationName;
		if (renamed) {
			await updateOrganizationDetails({
				organizationName: workspaceName,
				organizationId: target.organizationId,
			});
		}

		const result = await sendOrganizationInvites(
			emails,
			target.organizationId,
			"member",
			{ sendEmailNotifications: true },
		);
		const failed = new Set(result.failedEmails);
		const invited = emails.filter((email) => !failed.has(email));

		if (invited.length === 0) {
			return {
				ok: false,
				reason: "error",
				message: `Invites couldn't be sent to ${result.failedEmails.join(", ")}. Try again.`,
			};
		}

		trackServerEvent(user.id, "team_path_invites_sent", {
			invites: invited.length,
			failed: failed.size,
			renamed,
		});

		return {
			ok: true,
			invited,
			failed: result.failedEmails,
			notEmailed: result.skippedEmails,
		};
	} catch (error) {
		console.error("[team-path] Could not start the team workspace", {
			error: error instanceof Error ? error.message : String(error),
		});
		return {
			ok: false,
			reason: "error",
			message:
				error instanceof Error &&
				error.message.startsWith("Too many invites sent")
					? error.message
					: undefined,
		};
	}
}
