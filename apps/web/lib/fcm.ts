import { createPrivateKey, createSign } from "node:crypto";
import { serverEnv } from "@cap/env";
import type { PushMessage, PushResult } from "@/lib/apns";

export interface FcmConfig {
	projectId: string;
	clientEmail: string;
	privateKey: string;
}

export interface FcmTransport {
	tokenUrl: string;
	apiUrl: string;
	timeoutMs: number;
}

export const GOOGLE_TOKEN_URL = "https://oauth2.googleapis.com/token";
export const FCM_SCOPE = "https://www.googleapis.com/auth/firebase.messaging";

const google: FcmTransport = {
	tokenUrl: GOOGLE_TOKEN_URL,
	apiUrl: "https://fcm.googleapis.com",
	timeoutMs: 5000,
};

// Google rejects an assertion that asks for more than an hour.
const ASSERTION_TTL_SECONDS = 60 * 60;
const ACCESS_TOKEN_REFRESH_MARGIN_MS = 5 * 60 * 1000;
const FCM_ERROR_TYPE = "type.googleapis.com/google.firebase.fcm.v1.FcmError";
const BAD_REQUEST_TYPE = "type.googleapis.com/google.rpc.BadRequest";

export const fcmConfig = (): FcmConfig | null => {
	const env = serverEnv();
	if (!env.FCM_PROJECT_ID || !env.FCM_CLIENT_EMAIL || !env.FCM_PRIVATE_KEY) {
		return null;
	}
	return {
		projectId: env.FCM_PROJECT_ID,
		clientEmail: env.FCM_CLIENT_EMAIL,
		privateKey: env.FCM_PRIVATE_KEY.replace(/\\n/g, "\n"),
	};
};

const base64url = (value: string | Buffer) =>
	Buffer.from(value).toString("base64url");

export const serviceAccountAssertion = (
	config: FcmConfig,
	now = Date.now(),
) => {
	const issuedAt = Math.floor(now / 1000);
	const header = base64url(JSON.stringify({ alg: "RS256", typ: "JWT" }));
	const claims = base64url(
		JSON.stringify({
			iss: config.clientEmail,
			scope: FCM_SCOPE,
			aud: GOOGLE_TOKEN_URL,
			iat: issuedAt,
			exp: issuedAt + ASSERTION_TTL_SECONDS,
		}),
	);
	const signer = createSign("RSA-SHA256");
	signer.update(`${header}.${claims}`);
	const signature = signer.sign(createPrivateKey(config.privateKey));
	return `${header}.${claims}.${base64url(signature)}`;
};

let cachedAccessToken: {
	value: string;
	expiresAt: number;
	clientEmail: string;
} | null = null;

let pendingAccessToken: {
	promise: Promise<string>;
	clientEmail: string;
} | null = null;

const requestAccessToken = async (
	config: FcmConfig,
	transport: FcmTransport,
	now: number,
) => {
	const response = await fetch(transport.tokenUrl, {
		method: "POST",
		body: new URLSearchParams({
			grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
			assertion: serviceAccountAssertion(config, now),
		}),
		signal: AbortSignal.timeout(transport.timeoutMs),
	});
	const body = await response.text();
	const granted = response.ok
		? (JSON.parse(body) as { access_token?: unknown; expires_in?: unknown })
		: {};
	if (
		typeof granted.access_token !== "string" ||
		typeof granted.expires_in !== "number"
	) {
		throw new Error(
			`Google token endpoint answered ${response.status}: ${body.slice(0, 300)}`,
		);
	}
	cachedAccessToken = {
		value: granted.access_token,
		expiresAt: now + granted.expires_in * 1000,
		clientEmail: config.clientEmail,
	};
	return granted.access_token;
};

export const accessToken = async (
	config: FcmConfig,
	transport: FcmTransport = google,
	now = Date.now(),
) => {
	if (
		cachedAccessToken &&
		cachedAccessToken.clientEmail === config.clientEmail &&
		now < cachedAccessToken.expiresAt - ACCESS_TOKEN_REFRESH_MARGIN_MS
	) {
		return cachedAccessToken.value;
	}
	if (pendingAccessToken?.clientEmail === config.clientEmail) {
		return pendingAccessToken.promise;
	}
	const pending = {
		promise: requestAccessToken(config, transport, now),
		clientEmail: config.clientEmail,
	};
	pendingAccessToken = pending;
	try {
		return await pending.promise;
	} finally {
		if (pendingAccessToken === pending) pendingAccessToken = null;
	}
};

export const resetAccessTokenCache = () => {
	cachedAccessToken = null;
	pendingAccessToken = null;
};

export const fcmPayload = (installationId: string, message: PushMessage) =>
	JSON.stringify({
		message: {
			fid: installationId,
			notification: { title: message.title, body: message.body },
			data: { capId: message.capId },
		},
	});

// UNREGISTERED is the code Firebase documents for a registration that is gone. INVALID_ARGUMENT also
// covers a bad payload, so it only counts against the installation ID when the response names that
// field; a 404 without the FCM code is something else, such as a wrong project id, and must not
// delete registrations.
const classify = (status: number, body: string): PushResult => {
	if (status === 200) return "sent";
	try {
		const { error } = JSON.parse(body) as {
			error?: {
				details?: {
					"@type"?: string;
					errorCode?: string;
					fieldViolations?: { field?: string }[];
				}[];
			};
		};
		const details = error?.details ?? [];
		if (
			details.some(
				(detail) =>
					detail["@type"] === FCM_ERROR_TYPE &&
					detail.errorCode === "UNREGISTERED",
			)
		) {
			return "invalid-token";
		}
		if (
			status === 400 &&
			details.some(
				(detail) =>
					detail["@type"] === BAD_REQUEST_TYPE &&
					detail.fieldViolations?.some(
						(violation) => violation.field === "message.fid",
					),
			)
		) {
			return "invalid-token";
		}
	} catch {}
	return "failed";
};

const sendOne = async (
	config: FcmConfig,
	transport: FcmTransport,
	authorization: string,
	installationId: string,
	message: PushMessage,
): Promise<PushResult> => {
	try {
		const response = await fetch(
			`${transport.apiUrl}/v1/projects/${encodeURIComponent(config.projectId)}/messages:send`,
			{
				method: "POST",
				headers: {
					authorization: `Bearer ${authorization}`,
					"content-type": "application/json",
				},
				body: fcmPayload(installationId, message),
				signal: AbortSignal.timeout(transport.timeoutMs),
			},
		);
		const body = await response.text();
		const result = classify(response.status, body);
		if (result === "failed") {
			console.error("FCM push failed", { status: response.status, body });
		}
		return result;
	} catch {
		return "failed";
	}
};

export async function sendFcmPushes(
	config: FcmConfig,
	installationIds: string[],
	message: PushMessage,
	transport: FcmTransport = google,
): Promise<Map<string, PushResult>> {
	const results = new Map<string, PushResult>();
	if (installationIds.length === 0) return results;

	let authorization: string;
	try {
		authorization = await accessToken(config, transport);
	} catch (error) {
		console.error("FCM access token could not be obtained", error);
		for (const installationId of installationIds) {
			results.set(installationId, "failed");
		}
		return results;
	}

	const sent = await Promise.all(
		installationIds.map((installationId) =>
			sendOne(config, transport, authorization, installationId, message),
		),
	);
	installationIds.forEach((installationId, index) => {
		results.set(installationId, sent[index] ?? "failed");
	});
	return results;
}
