"use server";

import { verifyPassword as verifyPlainPassword } from "@cap/database/crypto";
import { revalidatePath } from "next/cache";
import { isPasswordAttemptLimited } from "@/lib/password-attempt-limit";
import {
	passwordAttemptResourceKey,
	TOO_MANY_PASSWORD_ATTEMPTS,
} from "@/lib/password-attempts";
import { setVerifiedPasswordCookie } from "@/lib/password-cookie";
import { getPublicCollectionPasswordHash } from "@/lib/public-collections";
import { RATE_LIMIT_IDS } from "@/lib/rate-limit";

export async function verifyCollectionPassword(
	collectionId: string,
	password: string,
) {
	try {
		if (!collectionId || typeof password !== "string") {
			return { success: false, error: "Failed to verify password" };
		}

		const resourceKey = passwordAttemptResourceKey(collectionId);
		if (!resourceKey) {
			return { success: false, error: "Failed to verify password" };
		}

		if (
			await isPasswordAttemptLimited(
				{
					perClient: RATE_LIMIT_IDS.COLLECTION_PASSWORD,
					perViewer: RATE_LIMIT_IDS.PASSWORD_PER_VIEWER,
					perResource: RATE_LIMIT_IDS.PASSWORD_PER_RESOURCE,
				},
				`collection:${resourceKey}`,
			)
		) {
			return { success: false, error: TOO_MANY_PASSWORD_ATTEMPTS };
		}

		// Missing hash and wrong password are expected outcomes (typos, links to
		// collections whose password was since removed) — return without logging
		// so console.error stays reserved for genuine failures.
		const passwordHash = await getPublicCollectionPasswordHash(collectionId);
		// Space passwords are saved trimmed, so a pasted one with stray
		// spaces is checked trimmed too.
		const trimmed = password.trim();
		const valid = passwordHash
			? (await verifyPlainPassword(passwordHash, password)) ||
				(trimmed !== password &&
					trimmed !== "" &&
					(await verifyPlainPassword(passwordHash, trimmed)))
			: false;
		if (!passwordHash || !valid) {
			return { success: false, error: "Failed to verify password" };
		}

		await setVerifiedPasswordCookie(passwordHash);
		revalidatePath(`/c/${encodeURIComponent(collectionId)}`);

		return { success: true, value: "Password verified" };
	} catch (error) {
		console.error("Error verifying collection password:", error);
		return { success: false, error: "Failed to verify password" };
	}
}
