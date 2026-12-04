import type { User } from "@cap/web-domain";
import { and, eq, isNull } from "drizzle-orm";
import { db } from "../index.ts";
import { users } from "../schema.ts";
import { normalizeEmailAddress } from "./domain-utils.ts";
import { GOOGLE_ONE_TAP_PROVIDER_ID } from "./google-one-tap.ts";

export type ProvenEmailSignIn = {
	provider: string | undefined;
	profile: unknown;
	oneTapEmail?: unknown;
	ssoEmail?: string | null;
};

function verifiedClaimEmail(profile: unknown) {
	if (!profile || typeof profile !== "object") return null;
	const claims = profile as { email?: unknown; email_verified?: unknown };
	if (claims.email_verified !== true || typeof claims.email !== "string")
		return null;
	return claims.email;
}

export function provenSignInEmail(input: ProvenEmailSignIn): string | null {
	let email: string | null = null;
	switch (input.provider) {
		case "google":
		case "oidc":
			email = verifiedClaimEmail(input.profile);
			break;
		case GOOGLE_ONE_TAP_PROVIDER_ID:
			email = typeof input.oneTapEmail === "string" ? input.oneTapEmail : null;
			break;
		case "workos":
			email = input.ssoEmail ?? null;
			break;
	}
	if (!email) return null;
	const normalized = normalizeEmailAddress(email);
	return normalized.includes("@") ? normalized : null;
}

export async function recordProvenEmail(
	userId: User.UserId,
	input: ProvenEmailSignIn,
) {
	const email = provenSignInEmail(input);
	if (!email) return false;
	const result = await db()
		.update(users)
		.set({ emailVerified: new Date() })
		.where(
			and(
				eq(users.id, userId),
				eq(users.email, email),
				isNull(users.emailVerified),
			),
		);
	const header = Array.isArray(result) ? result[0] : result;
	return (
		((header as { affectedRows?: number } | undefined)?.affectedRows ?? 0) > 0
	);
}
