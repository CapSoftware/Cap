import "server-only";

import { type LookupAddress, lookup } from "node:dns";
import { request } from "node:https";
import { BlockList, isIP, type LookupFunction } from "node:net";

const maxDocumentBytes = 5_120;
const fetchTimeoutMs = 5_000;
const successTtlMs = 10 * 60_000;
const failureTtlMs = 60_000;
const maxCacheEntries = 500;

export type McpClientMetadata = {
	clientId: string;
	clientName: string;
	redirectUris: string[];
};

const blocked = new BlockList();
for (const [address, prefix] of [
	["0.0.0.0", 8],
	["10.0.0.0", 8],
	["100.64.0.0", 10],
	["127.0.0.0", 8],
	["169.254.0.0", 16],
	["172.16.0.0", 12],
	["192.0.0.0", 24],
	["192.0.2.0", 24],
	["192.88.99.0", 24],
	["192.168.0.0", 16],
	["198.18.0.0", 15],
	["198.51.100.0", 24],
	["203.0.113.0", 24],
	["224.0.0.0", 4],
	["240.0.0.0", 4],
] as const)
	blocked.addSubnet(address, prefix, "ipv4");
for (const [address, prefix] of [
	["::", 128],
	["::1", 128],
	["64:ff9b::", 96],
	["64:ff9b:1::", 48],
	["100::", 64],
	["2001::", 23],
	["2001:db8::", 32],
	["2002::", 16],
	["fc00::", 7],
	["fe80::", 10],
	["ff00::", 8],
] as const)
	blocked.addSubnet(address, prefix, "ipv6");

export const isPublicAddress = (address: string) => {
	const family = isIP(address);
	if (family === 4) return !blocked.check(address, "ipv4");
	if (family === 6) return !blocked.check(address, "ipv6");
	return false;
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

const publicOnlyLookup: LookupFunction = (hostname, options, callback) => {
	lookup(hostname, { ...options, all: true }, (error, addresses) => {
		if (error) return callback(error, "", 0);
		const list = addresses as LookupAddress[];
		if (
			list.length === 0 ||
			list.some((entry) => !isPublicAddress(entry.address))
		)
			return callback(
				Object.assign(new Error("Address not allowed"), { code: "EACCES" }),
				"",
				0,
			);
		if (options.all) return callback(null, list as never, 0);
		const [first] = list;
		if (!first) return callback(new Error("No address"), "", 0);
		callback(null, first.address, first.family);
	});
};

const download = (url: URL) =>
	new Promise<string | null>((resolve) => {
		let settled = false;
		const finish = (value: string | null) => {
			if (settled) return;
			settled = true;
			clearTimeout(timer);
			resolve(value);
		};
		const req = request(
			url,
			{
				method: "GET",
				lookup: publicOnlyLookup,
				headers: {
					Accept: "application/json",
					"User-Agent": "Cap-MCP-Client-Metadata",
				},
			},
			(response) => {
				if (response.statusCode !== 200) {
					response.resume();
					req.destroy();
					return finish(null);
				}
				const chunks: Buffer[] = [];
				let size = 0;
				response.on("data", (chunk: Buffer) => {
					size += chunk.length;
					if (size > maxDocumentBytes) {
						req.destroy();
						return finish(null);
					}
					chunks.push(chunk);
				});
				response.on("end", () =>
					finish(Buffer.concat(chunks).toString("utf8")),
				);
				response.on("error", () => finish(null));
			},
		);
		const timer = setTimeout(() => {
			req.destroy();
			finish(null);
		}, fetchTimeoutMs);
		req.on("error", () => finish(null));
		req.end();
	});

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
	const entry = {
		expiresAt: now + successTtlMs,
		value: download(new URL(clientId)).then((body) => {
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
