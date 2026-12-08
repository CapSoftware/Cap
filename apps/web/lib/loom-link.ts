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
import { and, asc, desc, eq, inArray, isNull } from "drizzle-orm";
import { Effect } from "effect";
import { headers } from "next/headers";
import { notFound, redirect } from "next/navigation";
import { parseLoomLinkSlug } from "@/lib/loom-link-path";
import { runPromise } from "@/lib/server";
import { resolveShareDomainOrganization } from "@/lib/share-web-url";

type Viewer = {
	id: User.UserId;
	activeOrganizationId: Organisation.OrganisationId;
};

// Loom writes `80`, `80s` or `1m20s`. Cap's `?t=` only reads whole seconds.
const startTimeQuery = (value: string | string[] | undefined) => {
	const time = Array.isArray(value) ? value[0] : value;
	const match = /^(?:(\d{1,4})m)?(?:(\d{1,6})s?)?$/.exec(time ?? "");
	const seconds = Number(match?.[1] ?? 0) * 60 + Number(match?.[2] ?? 0);
	return seconds > 0 ? `?t=${seconds}` : "";
};

const getMemberOrganizationIds = async (viewer: Viewer | null) => {
	if (!viewer) return [];
	const memberships = await db()
		.select({ organizationId: organizationMembers.organizationId })
		.from(organizationMembers)
		.where(eq(organizationMembers.userId, viewer.id));
	return memberships.map(({ organizationId }) => organizationId);
};

const findImports = (
	loomVideoId: string,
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
				eq(importedVideos.sourceId, loomVideoId),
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

/**
 * Cap Cloud only searches the custom domain's organization or the viewer's own
 * ones. Anyone can import a public Loom video, so a wider search would let one
 * organization answer for another's link, and `imported_videos` is only
 * indexed by organization. A self-hosted instance searches all of its own.
 *
 * A video the viewer may not open gets the same answer as one that was never
 * imported, so a Loom link never reveals a private Cap.
 */
export async function followLoomLink({
	slug,
	time,
	view,
}: {
	slug: string;
	time: string | string[] | undefined;
	view: "s" | "embed";
}): Promise<never> {
	const loomVideoId = parseLoomLinkSlug(slug);
	if (!loomVideoId) notFound();

	const [viewer, domainOrganization] = await Promise.all([
		getCurrentUser(),
		headers().then(resolveShareDomainOrganization),
	]);
	const query = startTimeQuery(time);

	let organizationIds: Organisation.OrganisationId[] | null = null;
	if (domainOrganization) organizationIds = [domainOrganization.id];
	else if (buildEnv.NEXT_PUBLIC_IS_CAP === "true")
		organizationIds = await getMemberOrganizationIds(viewer);

	if (organizationIds?.length !== 0) {
		const imports = await findImports(loomVideoId, organizationIds, viewer);
		for (const { id } of imports) {
			if (await canOpen(id)) redirect(`/${view}/${id}${query}`);
		}
	}

	if (view === "embed") notFound();

	const loomPath = `/share/${loomVideoId}${query}`;
	// The session cookie only exists on the main origin.
	if (domainOrganization)
		redirect(new URL(loomPath, buildEnv.NEXT_PUBLIC_WEB_URL).toString());
	if (!viewer) redirect(`/login?next=${encodeURIComponent(loomPath)}`);
	notFound();
}
