import crypto from "node:crypto";
import {
	isRateLimited,
	RATE_LIMIT_IDS,
	rateLimitClientAddress,
} from "@/lib/rate-limit";

// Verification rows are looked up under MySQL's accent-insensitive default
// collation, so accented spellings of an address share one bucket.
const emailCodeRateLimitKey = (scope: string, value: string) =>
	`${scope}:${crypto
		.createHash("sha256")
		.update(value.normalize("NFKD").replace(/\p{M}/gu, ""))
		.digest("hex")}`;

async function isSignInCodeLimited(
	ruleId: string,
	scope: string,
	email: string,
	headers: Headers,
) {
	const network =
		process.env.VERCEL === "1" ? rateLimitClientAddress(headers) : undefined;
	if (
		network &&
		(await isRateLimited(ruleId, {
			key: emailCodeRateLimitKey(`${scope}-network`, network),
			headers,
		}))
	) {
		return true;
	}

	return isRateLimited(ruleId, {
		key: emailCodeRateLimitKey(scope, email),
		headers,
	});
}

export const isEmailCodeSendLimited = (email: string, headers: Headers) =>
	isSignInCodeLimited(
		RATE_LIMIT_IDS.AUTH_OTP_SEND,
		"email-code-send",
		email,
		headers,
	);

export const isEmailCodeVerifyLimited = (email: string, headers: Headers) =>
	isSignInCodeLimited(
		RATE_LIMIT_IDS.AUTH_OTP_VERIFY,
		"email-code-verify",
		email,
		headers,
	);

export const isEmailChangeVerifyLimited = (email: string, headers?: Headers) =>
	isRateLimited(RATE_LIMIT_IDS.AUTH_OTP_VERIFY, {
		key: emailCodeRateLimitKey("email-change-verify", email),
		headers,
	});

export const isEmailChangeSendLimited = (email: string, headers?: Headers) =>
	isRateLimited(RATE_LIMIT_IDS.AUTH_OTP_SEND, {
		key: emailCodeRateLimitKey("email-change-send", email),
		headers,
	});
