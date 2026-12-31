import "server-only";

import { isIP } from "node:net";
import { readPublicHttpsText } from "./public-https";
import { isRateLimited, RATE_LIMIT_IDS } from "./rate-limit";

export { isPublicAddress } from "./public-https";

const maxDocumentBytes = 5_120;
const fetchTimeoutMs = 5_000;
const successTtlMs = 10 * 60_000;
const failureTtlMs = 60_000;
const maxCacheEntries = 500;
const maxDownloadsInFlight = 16;

export type McpClientMetadata = {
	clientId: string;
	clientName: string;
	redirectUris: string[];
};

export const isMcpClientMetadataUrl = (value: string) => {
	if (value.length > 128) return false;
	try {
		const url = new URL(value);
		return (
			url.protocol === "https:" &&
			url.port === "" &&
			url.username === "" &&
			url.password === "" &&
			url.search === "" &&
			url.hash === "" &&
			url.pathname !== "/" &&
			isIP(url.hostname.replace(/^\[|\]$/g, "")) === 0 &&
			url.hostname.includes(".") &&
			!url.pathname.split("/").some((part) => part === "." || part === "..") &&
			url.toString() === value
		);
	} catch {
		return false;
	}
};

const allowsPublicClient = (document: Record<string, unknown>) => {
	const supported = document.token_endpoint_auth_methods_supported;
	return (
		document.token_endpoint_auth_method === undefined ||
		document.token_endpoint_auth_method === "none" ||
		(Array.isArray(supported) && supported.includes("none"))
	);
};

export const parseMcpClientMetadata = (
	clientId: string,
	body: string,
	isRedirectUri: (value: string) => boolean,
): McpClientMetadata | null => {
	let data: unknown;
	try {
		data = JSON.parse(body);
	} catch {
		return null;
	}
	if (!data || typeof data !== "object" || Array.isArray(data)) return null;
	const document = data as Record<string, unknown>;
	const redirectUris = document.redirect_uris;
	const clientName = document.client_name ?? new URL(clientId).hostname;
	if (
		document.client_id !== clientId ||
		!Array.isArray(redirectUris) ||
		redirectUris.length < 1 ||
		redirectUris.length > 10 ||
		redirectUris.some(
			(uri) => typeof uri !== "string" || !isRedirectUri(uri),
		) ||
		typeof clientName !== "string" ||
		clientName.trim().length < 1 ||
		!allowsPublicClient(document) ||
		(document.grant_types !== undefined &&
			(!Array.isArray(document.grant_types) ||
				!document.grant_types.includes("authorization_code"))) ||
		(document.response_types !== undefined &&
			(!Array.isArray(document.response_types) ||
				!document.response_types.includes("code")))
	)
		return null;
	return {
		clientId,
		clientName: clientName.trim().slice(0, 100),
		redirectUris: redirectUris as string[],
	};
};

const cache = new Map<
	string,
	{ expiresAt: number; value: Promise<McpClientMetadata | null> }
>();

export const getMcpClientMetadata = (
	clientId: string,
	isRedirectUri: (value: string) => boolean,
) => {
	if (!isMcpClientMetadataUrl(clientId)) return Promise.resolve(null);
	const now = Date.now();
	const cached = cache.get(clientId);
	if (cached && cached.expiresAt > now) return cached.value;
	cache.delete(clientId);
	if (cache.size >= maxCacheEntries) {
		const oldest = cache.keys().next().value;
		if (oldest !== undefined) cache.delete(oldest);
	}
	const entry: {
		expiresAt: number;
		value: Promise<McpClientMetadata | null>;
	} = {
		expiresAt: now + successTtlMs,
		value: download(clientId).then((body) => {
			if (body === undefined) {
				if (cache.get(clientId) === entry) cache.delete(clientId);
				return null;
			}
			const metadata =
				body === null
					? null
					: parseMcpClientMetadata(clientId, body, isRedirectUri);
			if (!metadata) entry.expiresAt = Date.now() + failureTtlMs;
			return metadata;
		}),
	};
	cache.set(clientId, entry);
	return entry.value;
};

let downloadsInFlight = 0;

const download = async (clientId: string) => {
	if (downloadsInFlight >= maxDownloadsInFlight) return undefined;
	downloadsInFlight += 1;
	try {
		if (await isRateLimited(RATE_LIMIT_IDS.MCP_CLIENT_METADATA))
			return undefined;
		return await readPublicHttpsText(clientId, {
			timeoutMs: fetchTimeoutMs,
			maxBytes: maxDocumentBytes,
			accept: "application/json",
		});
	} finally {
		downloadsInFlight -= 1;
	}
};
