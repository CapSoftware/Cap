import "server-only";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	importedVideos,
	organizationMembers,
	organizations,
	videos,
} from "@cap/database/schema";
import { buildEnv } from "@cap/env";
import { provideOptionalAuth, VideosPolicy } from "@cap/web-backend";
import type { Organisation, User, Video } from "@cap/web-domain";
import {
	and,
	asc,
	desc,
	eq,
	inArray,
	isNull,
	like,
	type SQL,
} from "drizzle-orm";
import { Effect } from "effect";
import { headers } from "next/headers";
import { notFound, redirect } from "next/navigation";
import { parseLoomLinkSlug } from "@/lib/loom-link-path";
import { runPromise } from "@/lib/server";
import {
	findVerifiedDomainOrganization,
	requestShareHostname,
	resolveShareDomainOrganization,
} from "@/lib/share-web-url";

type Viewer = {
	id: User.UserId;
	activeOrganizationId: Organisation.OrganisationId;
};

type SearchParam = string | string[] | undefined;

const firstValue = (value: SearchParam) =>
	Array.isArray(value) ? value[0] : value;

// Cap's `?t=` would read Loom's `1m20s` as one second.
const parseStartTime = (value: SearchParam) => {
	const match = /^(?:(\d{1,4})m)?(?:(\d{1,6})s?)?$/.exec(
		firstValue(value) ?? "",
	);
	return Number(match?.[1] ?? 0) * 60 + Number(match?.[2] ?? 0);
};

const withQuery = (
	path: string,
	{ domain, startTime }: { domain?: string; startTime: number },
) => {
	const params = new URLSearchParams();
	if (domain) params.set("domain", domain);
	if (startTime > 0) params.set("t", String(startTime));
	const query = params.toString();
	return query ? `${path}?${query}` : path;
};

// `domain` is the custom domain a viewer left to reach their session. Forging
// it only selects the organization that already answers on that domain. An
// unknown domain must not fall back to a wider search, or the answer would show
// which domains exist.
const getDomainOrganizationIds = async (domain: string) => {
	const organization = await findVerifiedDomainOrganization(domain);
	return organization ? [organization.id] : [];
};

// Anyone can import a public Loom video, so searching all of Cap Cloud would
// let one organization answer for another's link.
const getCloudOrganizationIds = async (
	viewer: Viewer | null,
	domain: string | undefined,
) => {
	if (!viewer) return [];
	if (domain) return getDomainOrganizationIds(domain);
	const memberships = await db()
		.select({ organizationId: organizationMembers.organizationId })
		.from(organizationMembers)
		.where(eq(organizationMembers.userId, viewer.id));
	return memberships.map(({ organizationId }) => organizationId);
};

const queryImports = (
	matchesSource: SQL,
	organizationIds: Organisation.OrganisationId[] | null,
	viewer: Viewer | null,
) =>
	db()
		.select({ id: videos.id })
		.from(importedVideos)
		.innerJoin(organizations, eq(organizations.id, importedVideos.orgId))
		.innerJoin(videos, eq(videos.id, importedVideos.id))
		.where(
			and(
				organizationIds
					? inArray(importedVideos.orgId, organizationIds)
					: undefined,
				eq(importedVideos.source, "loom"),
				matchesSource,
				isNull(organizations.tombstoneAt),
			),
		)
		.orderBy(
			...(viewer
				? [desc(eq(importedVideos.orgId, viewer.activeOrganizationId))]
				: []),
			asc(videos.createdAt),
			asc(videos.id),
		);

const findImports = async (
	loomVideoId: string,
	organizationIds: Organisation.OrganisationId[] | null,
	viewer: Viewer | null,
) => {
	if (organizationIds?.length === 0) return [];
	const imports = await queryImports(
		eq(importedVideos.sourceId, loomVideoId),
		organizationIds,
		viewer,
	);
	if (imports.length > 0 || buildEnv.NEXT_PUBLIC_IS_CAP !== "true")
		return imports;

	// A concierge upload, which only Cap Cloud has, stores the title of a titled
	// Loom link with the ID. A suffix match reads every Loom import of the
	// searched organizations, so it only runs when the indexed match is empty.
	return queryImports(
		like(importedVideos.sourceId, `%-${loomVideoId}`),
		organizationIds,
		viewer,
	);
};

// A missing password still counts: the share page asks for it.
const canOpen = (videoId: Video.VideoId) =>
	Effect.flatMap(VideosPolicy, (policy) => policy.canView(videoId)).pipe(
		Effect.as(true),
		Effect.catchTags({
			PolicyDenied: () => Effect.succeed(false),
			VerifyVideoPasswordError: () => Effect.succeed(true),
		}),
		provideOptionalAuth,
		runPromise,
	);

// A video the viewer may not open gets the same answer as one that was never
// imported, so a Loom link never reveals a private Cap.
export async function followLoomLink({
	slug,
	searchParams,
	view,
}: {
	slug: string;
	searchParams: Record<string, SearchParam>;
	view: "s" | "embed";
}): Promise<never> {
	const loomVideoId = parseLoomLinkSlug(slug);
	if (!loomVideoId) notFound();

	const headersList = await headers();
	const [viewer, domainOrganization] = await Promise.all([
		getCurrentUser(),
		resolveShareDomainOrganization(headersList),
	]);
	const startTime = parseStartTime(searchParams.t);
	const domain = firstValue(searchParams.domain);

	let organizationIds: Organisation.OrganisationId[] | null = null;
	if (domainOrganization) organizationIds = [domainOrganization.id];
	else if (buildEnv.NEXT_PUBLIC_IS_CAP === "true")
		organizationIds = await getCloudOrganizationIds(viewer, domain);
	else if (domain) organizationIds = await getDomainOrganizationIds(domain);

	const imports = await findImports(loomVideoId, organizationIds, viewer);
	for (const { id } of imports) {
		if (await canOpen(id)) redirect(withQuery(`/${view}/${id}`, { startTime }));
	}

	const loomPath = `/${view === "embed" ? "embed" : "share"}/${loomVideoId}`;
	// The session cookie only exists on the main origin.
	if (domainOrganization) {
		const mainPath = withQuery(loomPath, {
			domain: requestShareHostname(headersList),
			startTime,
		});
		redirect(new URL(mainPath, buildEnv.NEXT_PUBLIC_WEB_URL).toString());
	}
	if (viewer || view === "embed") notFound();

	const next = withQuery(loomPath, { domain, startTime });
	redirect(`/login?next=${encodeURIComponent(next)}`);
}
