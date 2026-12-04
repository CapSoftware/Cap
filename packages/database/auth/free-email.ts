// Free and personal mailbox providers, vendored from
// https://github.com/microlinkhq/free-email-domains (MIT).

let domainsPromise: Promise<ReadonlySet<string>> | undefined;

function loadFreeEmailDomains(): Promise<ReadonlySet<string>> {
	domainsPromise ??= import("./free-email-domains.json").then(
		(module) => new Set<string>(module.default),
	);
	return domainsPromise;
}

export async function isFreeEmailDomain(domain: string): Promise<boolean> {
	const domains = await loadFreeEmailDomains();
	return domains.has(domain.trim().toLowerCase());
}
