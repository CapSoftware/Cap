import type { OrganizationSeatRequestStatus } from "@cap/database/schema";
import type { Organisation } from "@cap/web-domain";

export type SeatRequestOffer = {
	organizationId: Organisation.OrganisationId;
	organizationName: string;
	requested: boolean;
};

const DAY_MS = 24 * 60 * 60 * 1000;
export const SEAT_REQUEST_PENDING_MS = 30 * DAY_MS;
export const SEAT_REQUEST_DECLINE_QUIET_MS = 14 * DAY_MS;
export const SEAT_REQUEST_EMAIL_WINDOW_MS = 10 * 60 * 1000;

// A declined request keeps reading as requested to the member for a quiet
// period, so a decline never shows up as a rejection and the admins are not
// asked again straight away. Pending requests expire so an ignored one can be
// sent again later.
export function seatRequestIsOpen(
	request: {
		status: OrganizationSeatRequestStatus;
		requestedAt: Date | null;
		decidedAt: Date | null;
	},
	now: Date,
) {
	if (request.status === "pending")
		return (
			!!request.requestedAt &&
			now.getTime() - request.requestedAt.getTime() < SEAT_REQUEST_PENDING_MS
		);
	if (request.status === "declined")
		return (
			!!request.decidedAt &&
			now.getTime() - request.decidedAt.getTime() <
				SEAT_REQUEST_DECLINE_QUIET_MS
		);
	return false;
}

export const pendingSeatRequestCutoff = (now: Date) =>
	new Date(now.getTime() - SEAT_REQUEST_PENDING_MS);
