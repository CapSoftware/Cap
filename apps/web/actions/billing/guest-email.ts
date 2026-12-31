"use server";

import { headers } from "next/headers";
import { customCheckoutEnabled } from "@/lib/checkout/enabled";
import {
	emailHasPaidCapPlan,
	normalizeCheckoutEmail,
} from "@/lib/checkout/paid-account";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";

export type GuestCheckoutEmailResult = { ok: true } | { ok: false };

const MAX_EMAIL_LENGTH = 255;

// Checked before a signed-out checkout takes an email. Only a paid account is
// reported; anything that stops the check from running lets checkout go on.
export async function checkGuestCheckoutEmail(input: {
	email: string;
}): Promise<GuestCheckoutEmailResult> {
	const email =
		typeof input?.email === "string" ? normalizeCheckoutEmail(input.email) : "";
	if (
		!customCheckoutEnabled() ||
		!email ||
		email.length > MAX_EMAIL_LENGTH ||
		!email.includes("@")
	) {
		return { ok: true };
	}

	try {
		if (
			await isRateLimited(RATE_LIMIT_IDS.GUEST_CHECKOUT, {
				headers: await headers(),
			})
		) {
			return { ok: true };
		}
		return (await emailHasPaidCapPlan(email)) ? { ok: false } : { ok: true };
	} catch (error) {
		console.error("Guest checkout email check failed", {
			error: error instanceof Error ? error.name : "unknown",
		});
		return { ok: true };
	}
}
