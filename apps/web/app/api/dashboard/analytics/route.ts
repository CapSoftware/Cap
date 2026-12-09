import { getCurrentUser } from "@cap/database/auth/session";
import { buildEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import { Organisation } from "@cap/web-domain";
import type { NextRequest } from "next/server";

import { getOrganizationAccess } from "@/actions/organization/authorization";
import { getOrgAnalyticsData } from "@/app/(org)/dashboard/analytics/data";
import type { AnalyticsRange } from "@/app/(org)/dashboard/analytics/types";
import { canViewCapAnalytics } from "@/lib/cap-analytics-access";
import { canViewSpaceAnalytics } from "@/lib/space-analytics-access";

const RANGE_VALUES: AnalyticsRange[] = ["24h", "7d", "30d", "lifetime"];

export const dynamic = "force-dynamic";

export async function GET(request: NextRequest) {
	const user = await getCurrentUser();
	if (!user) return Response.json({ error: "Unauthorized" }, { status: 401 });
	if (buildEnv.NEXT_PUBLIC_IS_CAP === "true" && !userIsPro(user))
		return Response.json({ error: "Upgrade required" }, { status: 403 });

	const { searchParams } = new URL(request.url);
	const requestedOrgId = searchParams.get("orgId");
	const orgId = requestedOrgId ?? user.activeOrganizationId;
	const spaceId = searchParams.get("spaceId") ?? undefined;
	const capId = searchParams.get("capId") ?? undefined;

	if (!orgId)
		return Response.json({ error: "No active organization" }, { status: 400 });

	if (requestedOrgId && requestedOrgId !== user.activeOrganizationId) {
		return Response.json({ error: "Forbidden" }, { status: 403 });
	}

	const rangeParam = (searchParams.get("range") ?? "7d") as AnalyticsRange;
	const range: AnalyticsRange = RANGE_VALUES.includes(rangeParam)
		? rangeParam
		: "7d";

	try {
		if (
			!(await getOrganizationAccess(
				user.id,
				Organisation.OrganisationId.make(orgId),
			))
		) {
			return Response.json({ error: "Forbidden" }, { status: 403 });
		}

		if (spaceId && !(await canViewSpaceAnalytics(user.id, orgId, spaceId))) {
			return Response.json({ error: "Forbidden" }, { status: 403 });
		}

		if (capId && !(await canViewCapAnalytics(user.id, orgId, capId))) {
			return Response.json({ error: "Forbidden" }, { status: 403 });
		}

		const data = await getOrgAnalyticsData(orgId, range, spaceId, capId);
		return Response.json({ data });
	} catch (error) {
		console.error("Failed to load analytics", error);
		return Response.json(
			{ error: "Failed to load analytics" },
			{ status: 500 },
		);
	}
}
