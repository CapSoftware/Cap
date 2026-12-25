import { lookup } from "node:dns/promises";
import { Agent as HttpAgent } from "node:http";
import { Agent as HttpsAgent } from "node:https";
import { isIP } from "node:net";
import { buildEnv, NODE_ENV } from "@cap/env";
import {
	dialableAddresses,
	isPrivateAddress,
	publicOnlyLookup,
} from "@cap/web-backend/src/S3Buckets/PublicAddress";

export { isPrivateAddress, publicOnlyLookup };

export function shouldBlockPrivateS3Endpoints() {
	return buildEnv.NEXT_PUBLIC_IS_CAP === "true" && NODE_ENV === "production";
}

export async function isBlockedS3Endpoint(
	endpoint: string,
	resolve: (hostname: string) => Promise<string[]> = async (hostname) =>
		(await lookup(hostname, { all: true, verbatim: true })).map(
			(entry) => entry.address,
		),
) {
	let url: URL;
	try {
		url = new URL(endpoint);
	} catch {
		return true;
	}

	if (url.protocol !== "http:" && url.protocol !== "https:") return true;
	if (url.username || url.password) return true;

	const hostname = url.hostname
		.toLowerCase()
		.replace(/^\[|\]$/g, "")
		.replace(/\.$/, "");
	if (!hostname) return true;
	if (
		hostname === "localhost" ||
		hostname.endsWith(".localhost") ||
		hostname.endsWith(".internal")
	) {
		return true;
	}

	if (isIP(hostname)) return isPrivateAddress(hostname);

	try {
		const addresses = await resolve(hostname);
		return dialableAddresses(addresses, (address) => address) === null;
	} catch {
		return true;
	}
}

const restrictedCustomStorageHostSuffixes = [
	"trycloudflare.com",
	"lhr.life",
	"localhost.run",
	"serveo.net",
	"serveousercontent.com",
	"ngrok.io",
	"ngrok.app",
	"ngrok-free.app",
	"ngrok-free.dev",
	"ngrok.dev",
	"loca.lt",
	"localtunnel.me",
	"pinggy.link",
	"pinggy.online",
	"a.pinggy.io",
	"bore.pub",
	"tunnelmole.net",
	"devtunnels.ms",
	"telebit.io",
	"localxpose.io",
	"loclx.io",
	"ply.gg",
	"playit.gg",
	"serveo.io",
	"zrok.io",
	"share.zrok.io",
	"packetriot.net",
	"webhook.site",
	"requestbin.net",
	"pipedream.net",
	"oast.fun",
	"oast.pro",
	"oast.live",
	"oast.site",
	"oast.online",
	"oast.me",
	"interact.sh",
	"burpcollaborator.net",
	"oastify.com",
];

export function isRestrictedCustomStorageHost(endpoint: string) {
	let url: URL;
	try {
		url = new URL(endpoint.trim());
	} catch {
		return false;
	}
	const hostname = url.hostname
		.toLowerCase()
		.replace(/^\[|\]$/g, "")
		.replace(/\.$/, "");
	if (isIP(hostname)) return true;
	return restrictedCustomStorageHostSuffixes.some(
		(suffix) => hostname === suffix || hostname.endsWith(`.${suffix}`),
	);
}

export const isDisallowedCustomStorageEndpoint = (endpoint: string) =>
	Boolean(endpoint.trim()) &&
	shouldBlockPrivateS3Endpoints() &&
	isRestrictedCustomStorageHost(endpoint);

export const blockedS3EndpointMessage =
	"Invalid endpoint. Please provide a public S3-compatible endpoint URL.";

export const isDisallowedS3Endpoint = async (endpoint: string) =>
	Boolean(endpoint) &&
	shouldBlockPrivateS3Endpoints() &&
	(await isBlockedS3Endpoint(endpoint));

export const publicOnlyS3Agents = () =>
	shouldBlockPrivateS3Endpoints()
		? {
				httpAgent: new HttpAgent({ lookup: publicOnlyLookup }),
				httpsAgent: new HttpsAgent({ lookup: publicOnlyLookup }),
			}
		: undefined;
