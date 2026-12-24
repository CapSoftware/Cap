import { createHmac, timingSafeEqual } from "node:crypto";
import { serverEnv } from "@cap/env";
import { type ServerSecret, serverSecrets } from "../server-secrets.ts";

const sign = (
	email: string,
	key: ServerSecret = serverSecrets("email-unsubscribe").sign,
) =>
	createHmac("sha256", key)
		.update(`email-unsubscribe:${email.trim().toLowerCase()}`)
		.digest("base64url");

export const unsubscribeUrl = (email: string) =>
	`${serverEnv().WEB_URL}/api/email/unsubscribe?${new URLSearchParams({ email, token: sign(email) })}`;

export const isUnsubscribeToken = (email: string, token: string) =>
	serverSecrets("email-unsubscribe").verify.some((key) => {
		const expected = Buffer.from(sign(email, key));
		const received = Buffer.from(token);
		return (
			expected.length === received.length && timingSafeEqual(expected, received)
		);
	});
