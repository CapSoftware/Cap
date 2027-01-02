import { hkdfSync } from "node:crypto";
import { serverEnv } from "@cap/env";

export type ServerSecretPurpose =
	| "comment-media-token"
	| "desktop-reupload-token"
	| "developer-api-key"
	| "developer-upload-token"
	| "edit-transcript"
	| "email-change-code"
	| "email-unsubscribe"
	| "google-drive-state"
	| "meeting-ask-boundary"
	| "mobile-email-code"
	| "og-image"
	| "sso-login-intent"
	| "step-up-code"
	| "storage-object-token"
	| "transcript-search";

export type ServerSecret = string | Buffer;

export type ServerSecrets = {
	sign: ServerSecret;
	verify: readonly ServerSecret[];
};

const derived = new Map<string, Buffer>();

export function deriveServerSecret(
	secret: string,
	purpose: ServerSecretPurpose,
): Buffer {
	const id = `${purpose}\u0000${secret}`;
	const cached = derived.get(id);
	if (cached) return cached;
	const key = Buffer.from(
		hkdfSync("sha256", secret, "", `cap:${purpose}:v1`, 32),
	);
	derived.set(id, key);
	return key;
}

export function serverSecretsFrom(
	secret: string,
	purpose: ServerSecretPurpose,
	signWithDerived: boolean,
): ServerSecrets {
	const key = deriveServerSecret(secret, purpose);
	return { sign: signWithDerived ? key : secret, verify: [key, secret] };
}

export function derivedServerSecret(purpose: ServerSecretPurpose): Buffer {
	return deriveServerSecret(serverEnv().NEXTAUTH_SECRET, purpose);
}

export function serverSecrets(purpose: ServerSecretPurpose): ServerSecrets {
	const env = serverEnv();
	return serverSecretsFrom(
		env.NEXTAUTH_SECRET,
		purpose,
		env.CAP_DERIVED_SERVER_SECRETS,
	);
}
