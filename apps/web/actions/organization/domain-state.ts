import { db } from "@cap/database";
import { organizations } from "@cap/database/schema";
import type { Organisation } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { domainRevision } from "@/lib/domain-revision";

type Transaction = Parameters<
	Parameters<ReturnType<typeof db>["transaction"]>[0]
>[0];
type DomainRow = { customDomain: string | null; metadata: unknown };
export type DomainState = { host: string | null; revision: string | null };

function organizationMetadata(value: unknown) {
	if (value === null || value === undefined) return {};
	if (typeof value !== "object" || Array.isArray(value)) {
		throw new Error("Invalid organization metadata");
	}
	return value;
}

export function domainState(row: DomainRow): DomainState {
	const metadata = organizationMetadata(row.metadata);
	const revision = domainRevision(metadata);
	if ("customDomainRevision" in metadata && !revision) {
		throw new Error("Invalid domain revision");
	}
	return { host: row.customDomain, revision };
}

function sameDomain(row: DomainRow, expected: DomainState) {
	const current = domainState(row);
	return (
		current.host === expected.host && current.revision === expected.revision
	);
}

export async function ownsDomain(
	id: Organisation.OrganisationId,
	expected: DomainState,
) {
	if (!expected.host) return false;
	const owners = await db()
		.select({
			id: organizations.id,
			customDomain: organizations.customDomain,
			metadata: organizations.metadata,
		})
		.from(organizations)
		.where(eq(organizations.customDomain, expected.host))
		.limit(2);
	const [owner] = owners;
	return owners.length === 1 && owner?.id === id && sameDomain(owner, expected);
}

export async function saveDomain(
	tx: Transaction,
	id: Organisation.OrganisationId,
	expected: DomainState,
	host: string | null,
	verified: boolean,
) {
	const [row] = await tx
		.select({
			customDomain: organizations.customDomain,
			metadata: organizations.metadata,
			domainVerified: organizations.domainVerified,
		})
		.from(organizations)
		.where(eq(organizations.id, id))
		.limit(1)
		.for("update");
	if (!row || !sameDomain(row, expected)) return null;
	const changed = host !== expected.host;
	if (!changed && Boolean(row.domainVerified) === verified) return expected;
	if (host && changed) {
		const [conflict] = await tx
			.select({ id: organizations.id })
			.from(organizations)
			.where(eq(organizations.customDomain, host))
			.limit(1)
			.for("update");
		if (conflict) return null;
	}
	const revision = changed ? crypto.randomUUID() : expected.revision;
	await tx
		.update(organizations)
		.set({
			...(changed && {
				customDomain: host,
				metadata: {
					...organizationMetadata(row.metadata),
					customDomainRevision: revision,
				},
			}),
			domainVerified: verified ? new Date() : null,
		})
		.where(eq(organizations.id, id));
	return { host, revision };
}

export async function canRegisterDomain(
	id: Organisation.OrganisationId,
	expected: DomainState,
	host: string,
) {
	const [row] = await db()
		.select({
			customDomain: organizations.customDomain,
			metadata: organizations.metadata,
		})
		.from(organizations)
		.where(eq(organizations.id, id));
	if (!row || !sameDomain(row, expected)) return false;
	const owners = await db()
		.select({ id: organizations.id })
		.from(organizations)
		.where(eq(organizations.customDomain, host))
		.limit(2);
	return owners.every((owner) => owner.id === id);
}
