import { describe, expect, it, vi } from "vitest";
import { addSeats, previewAddSeats } from "@/actions/billing/current-plan";

const actions = vi.hoisted(() => ({
	previewSeatChange: vi.fn(),
	updateSeatQuantity: vi.fn(),
}));
vi.mock("@/actions/organization/update-seat-quantity", () => actions);
vi.mock("@/actions/organization/get-subscription-details", () => ({
	getSubscriptionDetails: async () => ({ currentQuantity: 4 }),
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "owner", activeOrganizationId: "org" }),
}));
vi.mock("@cap/database", () => ({
	db: () => ({
		select() {
			return this;
		},
		from() {
			return this;
		},
		where() {
			return this;
		},
		limit: async () => [{ id: "org" }],
	}),
}));

describe("checkout seat changes", () => {
	it.each([
		["preview", previewAddSeats, actions.previewSeatChange],
		["purchase", addSeats, actions.updateSeatQuantity],
	] as const)(
		"keeps payment recovery available during %s",
		async (_, run, action) => {
			const payment = {
				message: "Payment is pending.",
				paymentUrl: "https://invoice.stripe.com/i/example",
			};
			action.mockResolvedValueOnce({ success: false, ...payment });
			expect(await run(5)).toEqual({ ok: false, ...payment });
			expect(action).toHaveBeenCalledExactlyOnceWith("org", 5);
		},
	);

	it("does not return unexpected provider errors to the browser", async () => {
		const error = new Error("private diagnostics");
		actions.previewSeatChange.mockRejectedValueOnce(error);
		actions.updateSeatQuantity.mockRejectedValueOnce(error);

		expect(await previewAddSeats(5)).toEqual({
			ok: false,
			message: "Couldn't price the extra seats.",
		});
		expect(await addSeats(5)).toEqual({
			ok: false,
			message: expect.stringContaining("Refresh and check your seats"),
		});
	});

	it("reports a successful purchase only when the new quantity was applied", async () => {
		actions.updateSeatQuantity.mockResolvedValueOnce({
			success: true,
			newQuantity: 5,
		});
		expect(await addSeats(5)).toEqual({ ok: true, quantity: 5 });
	});
});
