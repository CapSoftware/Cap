import { parse } from "tldts";

const VERCEL_CNAME_TARGET = "cname.vercel-dns.com";
const VERCEL_A_RECORD = "76.76.21.21";

export const isSubdomain = (raw: string): boolean => {
	const input =
		raw
			.trim()
			.replace(/^https?:\/\//i, "")
			.split("/")[0] ?? "";
	if (!input) return false;
	const host = (input.replace(/\.$/, "").split(":")[0] || "").toLowerCase();
	const { subdomain } = parse(host);
	return Boolean(subdomain);
};

async function readProviderResponse(response: Response) {
	if (!response.ok)
		throw new Error(`Domain provider returned HTTP ${response.status}`);
	const body = await response.json();
	if (!body || typeof body !== "object" || Array.isArray(body) || body.error) {
		throw new Error("Invalid domain provider response");
	}
	return body;
}

function verifiedForHost(
	body: { name?: unknown; verified?: unknown },
	host: string,
) {
	if (
		(body.name !== undefined && body.name !== host) ||
		typeof body.verified !== "boolean"
	) {
		throw new Error("Invalid domain verification response");
	}
	return body.verified;
}

export const getConfigResponse = async (domain: string) => {
	const response = await fetch(
		`https://api.vercel.com/v6/domains/${domain.toLowerCase()}/config?teamId=${
			process.env.VERCEL_TEAM_ID
		}&strict=true`,
		{
			method: "GET",
			headers: {
				Authorization: `Bearer ${process.env.VERCEL_AUTH_TOKEN}`,
				"Content-Type": "application/json",
			},
			cache: "no-store",
		},
	).then(readProviderResponse);
	return response;
};

export const getDomainResponse = async (domain: string) => {
	const response = await fetch(
		`https://api.vercel.com/v9/projects/${
			process.env.VERCEL_PROJECT_ID
		}/domains/${domain.toLowerCase()}?teamId=${process.env.VERCEL_TEAM_ID}`,
		{
			method: "GET",
			headers: {
				Authorization: `Bearer ${process.env.VERCEL_AUTH_TOKEN}`,
				"Content-Type": "application/json",
			},
			cache: "no-store",
		},
	).then(readProviderResponse);
	return response;
};

export const verifyDomain = async (domain: string) => {
	const response = await fetch(
		`https://api.vercel.com/v9/projects/${
			process.env.VERCEL_PROJECT_ID
		}/domains/${domain.toLowerCase()}/verify?teamId=${
			process.env.VERCEL_TEAM_ID
		}&strict=true`,
		{
			method: "POST",
			headers: {
				Authorization: `Bearer ${process.env.VERCEL_AUTH_TOKEN}`,
				"Content-Type": "application/json",
			},
		},
	).then(readProviderResponse);
	return response;
};

export const addDomain = async (domain: string) => {
	const response = await fetch(
		`https://api.vercel.com/v9/projects/${process.env.VERCEL_PROJECT_ID}/domains?teamId=${process.env.VERCEL_TEAM_ID}`,
		{
			method: "POST",
			headers: {
				Authorization: `Bearer ${process.env.VERCEL_AUTH_TOKEN}`,
				"Content-Type": "application/json",
			},
			body: JSON.stringify({ name: domain }),
			cache: "no-store",
		},
	);
	const body = await response.json();
	if (!response.ok || body?.error || body?.name !== domain) {
		return {
			error: {
				status: response.status,
				message:
					typeof body?.error?.message === "string"
						? body.error.message
						: "Could not add domain",
			},
		};
	}
	return { name: domain };
};

export const getRequiredConfig = async (domain: string) => {
	// First try to get the records directly
	try {
		const recordsResponse = await fetch(
			`https://api.vercel.com/v4/domains/${domain.toLowerCase()}/records?limit=10&teamId=${
				process.env.VERCEL_TEAM_ID
			}`,
			{
				method: "GET",
				headers: {
					Authorization: `Bearer ${process.env.VERCEL_AUTH_TOKEN}`,
					"Content-Type": "application/json",
				},
				cache: "no-store",
			},
		).then(readProviderResponse);

		if (recordsResponse.records) {
			const aRecord = recordsResponse.records.find(
				(record: { type: string; name: string }) =>
					record.type === "A" && record.name === "",
			);

			if (aRecord) {
				return {
					configuredBy: "vercel",
					aValues: [aRecord.value],
					serviceType: "vercel",
				};
			}
		}
	} catch (_error) {
		// Continue to fallback
	}

	// Fallback to the old config endpoint
	const response = await fetch(
		`https://api.vercel.com/v6/domains/${domain.toLowerCase()}/config?teamId=${
			process.env.VERCEL_TEAM_ID
		}`,
		{
			method: "GET",
			headers: {
				Authorization: `Bearer ${process.env.VERCEL_AUTH_TOKEN}`,
				"Content-Type": "application/json",
			},
			cache: "no-store",
		},
	).then(readProviderResponse);

	// If we still don't have the A record, try the project domains endpoint
	if (!response.aValues || response.aValues.length === 0) {
		const projectResponse = await fetch(
			`https://api.vercel.com/v9/projects/${process.env.VERCEL_PROJECT_ID}/domains?teamId=${process.env.VERCEL_TEAM_ID}`,
			{
				method: "GET",
				headers: {
					Authorization: `Bearer ${process.env.VERCEL_AUTH_TOKEN}`,
					"Content-Type": "application/json",
				},
				cache: "no-store",
			},
		).then(readProviderResponse);

		if (projectResponse.domains) {
			const projectDomain = projectResponse.domains.find(
				(d: { name: string }) => d.name === domain,
			);
			if (projectDomain?.apexValue) {
				response.aValues = [projectDomain.apexValue];
			}
		}
	}

	return response;
};

export const checkDomainStatus = async (
	domain: string,
	canVerify?: () => Promise<boolean>,
) => {
	try {
		const [domainJson, configJson, requiredConfigJson] = await Promise.all([
			getDomainResponse(domain),
			getConfigResponse(domain),
			getRequiredConfig(domain).catch(() => null),
		]);

		if (typeof configJson.misconfigured !== "boolean") {
			throw new Error("Invalid domain configuration response");
		}
		const registered = verifiedForHost(domainJson, domain);
		let verified = false;
		if (!configJson.misconfigured) {
			if (!registered && canVerify && !(await canVerify())) {
				return { verified: false, error: "Domain changed" };
			}
			verified =
				registered || verifiedForHost(await verifyDomain(domain), domain);
		}

		const currentAValues = configJson.aValues || [];
		const subdomain = isSubdomain(domain);

		// Vercel's recommendations are the source of truth, but the config
		// endpoint can omit them (e.g. for domains not using Vercel DNS). Fall
		// back to the well-known Vercel targets so the setup UI always has a
		// record to display instead of rendering empty.
		let recommendedCNAME: Array<{ rank: number; value: string }> =
			configJson.recommendedCNAME || [];
		let recommendedIPv4: Array<{ rank: number; value: string[] | string }> =
			configJson.recommendedIPv4 || [];

		if (subdomain && recommendedCNAME.length === 0) {
			recommendedCNAME = [{ rank: 0, value: VERCEL_CNAME_TARGET }];
		}
		if (!subdomain && recommendedIPv4.length === 0) {
			recommendedIPv4 = [{ rank: 0, value: [VERCEL_A_RECORD] }];
		}

		const requiredAValue = requiredConfigJson?.aValues?.[0];

		return {
			verified,
			config: {
				...configJson,
				verification: domainJson?.verification || [],
				currentAValues,
				requiredAValue,
				recommendedCNAME,
				recommendedIPv4,
			},
			status: domainJson,
		};
	} catch (error) {
		console.error("checkDomainStatus failed", { domain, error });
		return {
			verified: false,
			error: "Failed to check domain status",
		};
	}
};
