import { describe, expect, it } from "vitest";
import {
	SEAT_REQUEST_DECLINE_QUIET_MS,
	SEAT_REQUEST_PENDING_MS,
	seatRequestIsOpen,
} from "@/lib/seat-request-state";

const now = new Date("2026-12-05T12:00:00Z");
const ago = (ms: number) => new Date(now.getTime() - ms);

describe("seatRequestIsOpen", () => {
	it("keeps a pending request open until it expires", () => {
		expect(
			seatRequestIsOpen(
				{ status: "pending", requestedAt: ago(1000), decidedAt: null },
				now,
			),
		).toBe(true);
		expect(
			seatRequestIsOpen(
				{
					status: "pending",
					requestedAt: ago(SEAT_REQUEST_PENDING_MS),
					decidedAt: null,
				},
				now,
			),
		).toBe(false);
	});

	it("reads a decline as requested during the quiet period only", () => {
		const declined = (decidedAt: Date) =>
			seatRequestIsOpen(
				{ status: "declined", requestedAt: ago(0), decidedAt },
				now,
			);
		expect(declined(ago(SEAT_REQUEST_DECLINE_QUIET_MS - 1000))).toBe(true);
		expect(declined(ago(SEAT_REQUEST_DECLINE_QUIET_MS))).toBe(false);
	});

	it("lets approved or cancelled requests be made again", () => {
		for (const status of ["approved", "cancelled"] as const)
			expect(
				seatRequestIsOpen(
					{ status, requestedAt: ago(0), decidedAt: ago(0) },
					now,
				),
			).toBe(false);
	});
});
