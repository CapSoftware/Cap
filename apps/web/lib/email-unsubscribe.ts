import { createHmac, timingSafeEqual } from "node:crypto";
import { serverEnv } from "@cap/env";

const PURPOSE = "cap-email-unsubscribe:v1";

const sign = (userId: string) =>
	createHmac("sha256", serverEnv().NEXTAUTH_SECRET)
		.update(`${PURPOSE}:${userId}`)
		.digest("base64url");

export const unsubscribeToken = (userId: string) => sign(userId);

export const verifyUnsubscribeToken = (
	userId: unknown,
	token: unknown,
): userId is string => {
	if (typeof userId !== "string" || typeof token !== "string") return false;
	if (!userId || userId.length > 64 || !token || token.length > 128)
		return false;
	const expected = Buffer.from(sign(userId));
	const actual = Buffer.from(token);
	return expected.length === actual.length && timingSafeEqual(expected, actual);
};

export const unsubscribeQuery = (userId: string) =>
	new URLSearchParams({ u: userId, t: unsubscribeToken(userId) }).toString();

export const unsubscribePageUrl = (webUrl: string, userId: string) =>
	`${webUrl}/email/unsubscribe?${unsubscribeQuery(userId)}`;

export const unsubscribeOneClickUrl = (webUrl: string, userId: string) =>
	`${webUrl}/api/email/unsubscribe?${unsubscribeQuery(userId)}`;
