import "server-only";

import { domainToASCII } from "node:url";
import { isDisposableEmailDomain } from "@cap/database/auth/disposable-email";
import { workEmailDomain } from "@cap/database/public-email-domains";
import { serverEnv } from "@cap/env";

function excludedDomains() {
	return new Set(
		(serverEnv().CAP_TEAM_PATH_EXCLUDED_DOMAINS ?? "")
			.split(",")
			.map((entry) => entry.trim().toLowerCase())
			.filter(Boolean),
	);
}

function domainForms(domain: string) {
	const ascii = domainToASCII(domain);
	return ascii && ascii !== domain ? [domain, ascii] : [domain];
}

export async function isTeamWorkDomain(domain: string | null | undefined) {
	if (!domain) return false;
	const forms = domainForms(domain);
	const excluded = excludedDomains();
	if (forms.some((form) => !workEmailDomain(form) || excluded.has(form)))
		return false;
	return !(await isDisposableEmailDomain(forms.at(-1) ?? domain));
}
