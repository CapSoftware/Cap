// HMAC signing for /api/og params. Metadata is always generated server-side
// (metadata consts / generateMetadata), so URLs carry a signature proving the
// text came from us — third parties can't render arbitrary copy on our
// branded endpoint. Unsigned/forged URLs fall back to the default image.

import { createHmac, timingSafeEqual } from "node:crypto";
import {
	type ServerSecret,
	serverSecretsFrom,
} from "@cap/database/server-secrets";

export type SignableOgParams = {
	title: string;
	tag?: string;
	description?: string;
};

// Read directly from process.env (what serverEnv wraps) — signing must not
// throw when the full env isn't validated, e.g. in unit tests. Sign + verify
// only need to agree within a deployment.
const secrets = () => {
	const secret = process.env.NEXTAUTH_SECRET;
	if (!secret) return null;
	return serverSecretsFrom(
		secret,
		"og-image",
		process.env.CAP_DERIVED_SERVER_SECRETS === "true",
	);
};

const payload = ({ title, tag, description }: SignableOgParams) =>
	[title, tag ?? "", description ?? ""].join("\n");

const signWith = (key: ServerSecret, params: SignableOgParams) =>
	createHmac("sha256", key).update(payload(params)).digest("hex").slice(0, 32);

export const signOgParams = (params: SignableOgParams) => {
	const keys = secrets();
	if (!keys) return "";
	return signWith(keys.sign, params);
};

export const verifyOgSignature = (
	params: SignableOgParams,
	signature: string | null,
) => {
	if (!signature) return false;
	const keys = secrets();
	if (!keys) return false;
	const provided = Buffer.from(signature);
	return keys.verify.some((key) => {
		const expected = Buffer.from(signWith(key, params));
		return (
			expected.length === provided.length &&
			timingSafeEqual(expected, provided)
		);
	});
};
