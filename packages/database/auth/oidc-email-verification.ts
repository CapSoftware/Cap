export function oidcEmailVerification(value: unknown) {
	if (value === true || value === "true") return "verified";
	if (value === false || value === "false") return "unverified";
	if (value === undefined || value === null) return "unknown";
	return "invalid";
}
