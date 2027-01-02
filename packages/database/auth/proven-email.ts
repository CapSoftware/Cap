import type { User } from "@cap/web-domain";
import { and, eq, isNull } from "drizzle-orm";
import { db } from "../index.ts";
import { users } from "../schema.ts";
import { normalizeEmailAddress } from "./domain-utils.ts";
import { GOOGLE_ONE_TAP_PROVIDER_ID } from "./google-one-tap.ts";
import { oidcEmailVerification } from "./oidc-email-verification.ts";

export type ProvenEmailSignIn = {
	provider: string | undefined;
	profile: unknown;
	idToken?: unknown;
	oneTapEmail?: unknown;
	ssoEmail?: string | null;
};

function verifiedClaimEmail(profile: unknown) {
	if (!profile || typeof profile !== "object") return null;
	const claims = profile as { email?: unknown; email_verified?: unknown };
	if (
		oidcEmailVerification(claims.email_verified) !== "verified" ||
		typeof claims.email !== "string"
	)
		return null;
	return claims.email;
}

// The sign-in event receives the provider's mapped profile, which drops
// email_verified, so the claims are read from the ID token instead. The token
// was validated during the same OAuth callback before this event runs.
export function idTokenClaims(idToken: unknown): unknown {
	if (typeof idToken !== "string") return null;
	const payload = idToken.split(".")[1];
	if (!payload) return null;
	try {
		return JSON.parse(Buffer.from(payload, "base64url").toString("utf8"));
	} catch {
		return null;
	}
}

export function provenSignInEmail(input: ProvenEmailSignIn): string | null {
	let email: string | null = null;
	switch (input.provider) {
		case "google":
		case "oidc":
			email =
				verifiedClaimEmail(input.profile) ??
				verifiedClaimEmail(idTokenClaims(input.idToken));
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
