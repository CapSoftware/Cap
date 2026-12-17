export function domainRevision(metadata: unknown): string | null {
	return metadata &&
		typeof metadata === "object" &&
		"customDomainRevision" in metadata &&
		typeof metadata.customDomainRevision === "string"
		? metadata.customDomainRevision
		: null;
}
