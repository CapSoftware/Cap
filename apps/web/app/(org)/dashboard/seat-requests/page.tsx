import { getCurrentUser } from "@cap/database/auth/session";
import type { Organisation } from "@cap/web-domain";
import { redirect } from "next/navigation";
import { getOrganizationAccess } from "@/actions/organization/authorization";
import { canManageOrganizationProSeats } from "@/lib/permissions/roles";
import { seatRequestsEnabled } from "@/lib/seat-requests";
import { OpenSeatRequests } from "./OpenSeatRequests";

const SEAT_REQUESTS_PATH =
	"/dashboard/settings/organization/members#seat-requests";

export default async function SeatRequestsPage(
	props: PageProps<"/dashboard/seat-requests">,
) {
	const user = await getCurrentUser();
	if (!user) redirect("/login");
	const { organizationId } = await props.searchParams;
	if (!seatRequestsEnabled() || typeof organizationId !== "string")
		redirect(SEAT_REQUESTS_PATH);

	const access = await getOrganizationAccess(
		user.id,
		organizationId as Organisation.OrganisationId,
	);
	if (!access || !canManageOrganizationProSeats(access.role))
		redirect("/dashboard/caps");
	if (user.activeOrganizationId === access.id) redirect(SEAT_REQUESTS_PATH);

	return (
		<OpenSeatRequests organizationId={access.id} path={SEAT_REQUESTS_PATH} />
	);
}
