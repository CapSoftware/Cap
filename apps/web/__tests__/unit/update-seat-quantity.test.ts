import { getCurrentUser } from "@cap/database/auth/session";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockDb = {
	select: vi.fn(),
	update: vi.fn(),
	from: vi.fn(),
	where: vi.fn(),
	limit: vi.fn(),
	set: vi.fn(),
};

const mockStripe = {
	invoices: { retrieve: vi.fn(), retrieveUpcoming: vi.fn() },
	subscriptions: {
		retrieve: vi.fn(),
		update: vi.fn(),
	},
};

vi.mock("@cap/database", () => ({
	db: () => mockDb,
}));

vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: vi.fn(),
}));

vi.mock("@cap/database/schema", () => ({
	organizationMembers: {
		id: "memberId",
		userId: "memberUserId",
		organizationId: "memberOrganizationId",
		hasProSeat: "memberHasProSeat",
	},
	organizations: {
		id: "organizationId",
		ownerId: "organizationOwnerId",
	},
	users: {
		id: "userId",
		inviteQuota: "inviteQuota",
		stripeCustomerId: "stripeCustomerId",
		stripeSubscriptionId: "stripeSubscriptionId",
	},
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: true },
}));

vi.mock("@cap/utils", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/utils")>();
	return { ...actual, stripe: () => mockStripe };
});

vi.mock("drizzle-orm", () => ({
	eq: vi.fn((field: unknown, value: unknown) => ({ field, value })),
}));

const revalidatePathMock = vi.fn();
vi.mock("next/cache", () => ({
	revalidatePath: revalidatePathMock,
}));

const mockGetCurrentUser = getCurrentUser as ReturnType<typeof vi.fn>;

function resetMockDb() {
	for (const key of Object.keys(mockDb)) {
		const fn = mockDb[key as keyof typeof mockDb];
		fn.mockClear();
	}
	mockDb.select.mockReturnValue(mockDb);
	mockDb.update.mockReturnValue(mockDb);
	mockDb.from.mockReturnValue(mockDb);
	mockDb.where.mockReturnValue(mockDb);
	mockDb.limit.mockResolvedValue([]);
	mockDb.set.mockReturnValue(mockDb);
}

function mockSeatLookup({
	currentQuantity,
	proSeatsUsed = 1,
}: {
	currentQuantity: number;
	proSeatsUsed?: number;
}) {
	mockGetCurrentUser.mockResolvedValue({
		id: "owner-1",
		email: "owner@example.com",
	});
	mockDb.limit
		.mockResolvedValueOnce([{ id: "org-1", ownerId: "owner-1" }])
		.mockResolvedValueOnce([
			{
				stripeCustomerId: "cus_1",
				stripeSubscriptionId: "sub_1",
				inviteQuota: currentQuantity,
			},
		]);
	mockDb.where
		.mockReturnValueOnce(mockDb)
		.mockReturnValueOnce(mockDb)
		.mockResolvedValueOnce(
			Array.from({ length: proSeatsUsed }, (_, index) => ({
				id: `member-${index}`,
				userId: index === 0 ? "owner-1" : `user-${index}`,
				hasProSeat: true,
			})),
		)
		.mockResolvedValueOnce([]);
	mockStripe.subscriptions.retrieve.mockResolvedValue({
		id: "sub_1",
		customer: "cus_1",
		cancel_at_period_end: false,
		items: {
			data: [{ id: "si_1", quantity: currentQuantity }],
		},
	});
}

const seatItem = { id: "si_1", quantity: 4, price: { id: "price_pro" } };
const pendingSubscription = {
	id: "sub_1",
	customer: "cus_1",
	cancel_at_period_end: false,
	items: { data: [seatItem] },
	pending_update: { subscription_items: [{ ...seatItem, quantity: 5 }] },
	latest_invoice: "in_1",
};
const openInvoice = {
	id: "in_1",
	customer: "cus_1",
	subscription: "sub_1",
	status: "open",
	billing_reason: "subscription_update",
	hosted_invoice_url: "https://invoice.stripe.com/i/example",
};

describe("updateSeatQuantity", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		resetMockDb();
		mockStripe.subscriptions.update.mockResolvedValue({
			id: "sub_1",
			pending_update: null,
		});
	});

	it.each([
		"price_1UBJpTFJxA1XpeSsQmAOhibr",
		"price_1UBJQuFJxA1XpeSsnxL2KhP7",
		"price_1U6C99FJxA1XpeSsUg1rXHo2",
	])(
		"never changes an add-on quantity through a contaminated Pro pointer: %s",
		async (priceId) => {
			mockSeatLookup({ currentQuantity: 1 });
			mockStripe.subscriptions.retrieve.mockResolvedValue({
				id: "sub_1",
				customer: "cus_1",
				items: {
					data: [{ id: "si_addon", price: { id: priceId }, quantity: 1 }],
				},
			});
			const { updateSeatQuantity } = await import(
				"@/actions/organization/update-seat-quantity"
			);
			await expect(
				updateSeatQuantity("org-1" as never, 2),
			).resolves.toMatchObject({
				success: false,
				message: expect.stringContaining("No matching Cap Pro subscription"),
			});
			expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
			expect(mockDb.set).not.toHaveBeenCalled();
		},
	);

	it("refuses to change a subscription belonging to a different customer", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_other",
			items: {
				data: [{ id: "si_pro", price: { id: "price_pro" }, quantity: 1 }],
			},
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);
		await expect(
			updateSeatQuantity("org-1" as never, 2),
		).resolves.toMatchObject({
			success: false,
			message: expect.stringContaining("No matching Cap Pro subscription"),
		});
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
		expect(mockDb.set).not.toHaveBeenCalled();
	});

	it.each(["previewSeatChange", "updateSeatQuantity"] as const)(
		"does not expose a pending invoice to a non-owner on %s",
		async (action) => {
			mockGetCurrentUser.mockResolvedValueOnce({ id: "member" });
			mockDb.limit.mockResolvedValueOnce([{ id: "org-1", ownerId: "owner" }]);
			const actions = await import(
				"@/actions/organization/update-seat-quantity"
			);
			expect(await actions[action]("org-1" as never, 5)).toEqual({
				success: false,
				message: expect.stringContaining("organization owner"),
			});
			expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
			expect(mockStripe.invoices.retrieve).not.toHaveBeenCalled();
		},
	);

	it("returns guidance before asking Stripe for a canceled plan preview", async () => {
		mockSeatLookup({ currentQuantity: 4 });
		mockStripe.subscriptions.retrieve.mockResolvedValueOnce({
			...pendingSubscription,
			status: "canceled",
			pending_update: null,
		});
		const { previewSeatChange } = await import(
			"@/actions/organization/update-seat-quantity"
		);
		expect(await previewSeatChange("org-1" as never, 5)).toEqual({
			success: false,
			message: expect.stringContaining("plan has ended"),
		});
		expect(mockStripe.invoices.retrieveUpcoming).not.toHaveBeenCalled();
	});

	it("immediately invoices seat increases and only stores the quota after Stripe applies the update", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		const result = await updateSeatQuantity("org-1" as never, 2);

		expect(result).toEqual({
			success: true,
			newQuantity: 2,
			cancelAtPeriodEnd: false,
		});
		expect(mockStripe.subscriptions.update).toHaveBeenCalledWith("sub_1", {
			items: [{ id: "si_1", quantity: 2 }],
			payment_behavior: "pending_if_incomplete",
			proration_behavior: "always_invoice",
		});
		expect(mockDb.set).toHaveBeenCalledWith({ inviteQuota: 2 });
	});

	it("does not store added seats when Stripe leaves the subscription update pending", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		mockStripe.subscriptions.update.mockResolvedValueOnce({
			id: "sub_1",
			pending_update: { expires_at: 123 },
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await expect(
			updateSeatQuantity("org-1" as never, 2),
		).resolves.toMatchObject({
			success: false,
			message: expect.stringContaining("awaiting payment"),
		});
		expect(mockDb.set).not.toHaveBeenCalled();
	});

	it("lets the owner complete payment on Stripe without granting the extra seat", async () => {
		mockSeatLookup({ currentQuantity: 4 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			...pendingSubscription,
			pending_update: null,
		});
		mockStripe.subscriptions.update.mockResolvedValueOnce(pendingSubscription);
		mockStripe.invoices.retrieve.mockResolvedValueOnce(openInvoice);
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		const result = await updateSeatQuantity("org-1" as never, 5);
		expect(result).toEqual({
			success: false,
			message: expect.stringContaining("5 seats"),
			paymentUrl: openInvoice.hosted_invoice_url,
		});
		expect(mockStripe.invoices.retrieve).toHaveBeenCalledWith("in_1");
		expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(1);
		expect(mockDb.set).not.toHaveBeenCalled();
	});

	it.each(["previewSeatChange", "updateSeatQuantity"] as const)(
		"reuses an unpaid invoice on %s instead of replacing it",
		async (action) => {
			mockSeatLookup({ currentQuantity: 4 });
			mockStripe.subscriptions.retrieve.mockResolvedValue(pendingSubscription);
			mockStripe.invoices.retrieve.mockResolvedValueOnce(openInvoice);
			const actions = await import(
				"@/actions/organization/update-seat-quantity"
			);

			await expect(actions[action]("org-1" as never, 5)).resolves.toMatchObject(
				{
					success: false,
					paymentUrl: openInvoice.hosted_invoice_url,
				},
			);
			expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
			expect(mockStripe.invoices.retrieveUpcoming).not.toHaveBeenCalled();
			expect(mockDb.set).not.toHaveBeenCalled();
		},
	);

	it.each([
		{ status: "void" },
		{ status: "paid" },
		{ billing_reason: "subscription_cycle" },
		{ subscription: "sub_other" },
		{ customer: "cus_other" },
		{ hosted_invoice_url: "https://invoice.stripe.com.invalid/example" },
		{ hosted_invoice_url: null },
	])("withholds an invalid payment link for %o", async (overrides) => {
		mockSeatLookup({ currentQuantity: 4 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			...pendingSubscription,
			latest_invoice: { ...openInvoice, ...overrides },
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		const result = await updateSeatQuantity("org-1" as never, 5);
		expect(result).toEqual({
			success: false,
			message: expect.stringContaining("Billing"),
		});
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
		expect(mockDb.set).not.toHaveBeenCalled();
	});

	it("does not replace or offer payment for a different pending change", async () => {
		mockSeatLookup({ currentQuantity: 4 });
		mockStripe.subscriptions.retrieve.mockResolvedValue(pendingSubscription);
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);
		const result = await updateSeatQuantity("org-1" as never, 6);
		expect(result).toEqual({
			success: false,
			message: expect.stringContaining("Another plan change"),
		});
		expect(mockStripe.invoices.retrieve).not.toHaveBeenCalled();
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
		expect(mockDb.set).not.toHaveBeenCalled();
	});

	it("keeps unexpected Stripe errors out of public results", async () => {
		mockSeatLookup({ currentQuantity: 4 });
		mockStripe.subscriptions.retrieve.mockRejectedValueOnce(
			new Error("private diagnostics"),
		);
		const { previewSeatChange } = await import(
			"@/actions/organization/update-seat-quantity"
		);
		await expect(previewSeatChange("org-1" as never, 5)).rejects.toThrow(
			"private diagnostics",
		);
		expect(mockDb.set).not.toHaveBeenCalled();
	});

	it("does not credit the current period when seats decrease", async () => {
		mockSeatLookup({ currentQuantity: 3 });
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await updateSeatQuantity("org-1" as never, 2);

		expect(mockStripe.subscriptions.update).toHaveBeenCalledWith("sub_1", {
			items: [{ id: "si_1", quantity: 2 }],
			proration_behavior: "none",
		});
	});

	it("keeps the scheduled cancellation when seats decrease", async () => {
		mockSeatLookup({ currentQuantity: 3 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 3 }],
			},
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		const result = await updateSeatQuantity("org-1" as never, 2);

		expect(result).toEqual({
			success: true,
			newQuantity: 2,
			cancelAtPeriodEnd: true,
		});
		expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(1);
		expect(mockStripe.subscriptions.update).toHaveBeenCalledWith("sub_1", {
			items: [{ id: "si_1", quantity: 2 }],
			proration_behavior: "none",
		});
		expect(mockDb.set).toHaveBeenCalledWith({ inviteQuota: 2 });
	});

	it("keeps the scheduled cancellation when the seat count is unchanged", async () => {
		mockSeatLookup({ currentQuantity: 3 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 3 }],
			},
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		const result = await updateSeatQuantity("org-1" as never, 3);

		expect(result).toMatchObject({ cancelAtPeriodEnd: true });

		expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(1);
		expect(mockStripe.subscriptions.update).toHaveBeenCalledWith("sub_1", {
			items: [{ id: "si_1", quantity: 3 }],
			proration_behavior: "none",
		});
	});

	it("leaves the scheduled cancellation untouched when a seat decrease fails", async () => {
		mockSeatLookup({ currentQuantity: 3 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 3 }],
			},
		});
		mockStripe.subscriptions.update.mockRejectedValueOnce(
			new Error("stripe unavailable"),
		);
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await expect(updateSeatQuantity("org-1" as never, 2)).rejects.toThrow(
			"stripe unavailable",
		);
		expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(1);
		expect(mockDb.set).not.toHaveBeenCalled();
	});

	it("reports a failed local save after a seat decrease without touching the scheduled cancellation", async () => {
		mockSeatLookup({ currentQuantity: 3 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 3 }],
			},
		});
		mockDb.set.mockImplementation(() => {
			throw new Error("db down");
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await expect(
			updateSeatQuantity("org-1" as never, 2),
		).resolves.toMatchObject({
			success: false,
			message: expect.stringContaining(
				"Stripe updated your plan to 2 seats. Cap is still syncing.",
			),
		});
		expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(1);
		expect(mockStripe.subscriptions.update).toHaveBeenCalledWith("sub_1", {
			items: [{ id: "si_1", quantity: 2 }],
			proration_behavior: "none",
		});
	});

	it("clears the scheduled cancellation before a seat increase", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 1 }],
			},
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		const result = await updateSeatQuantity("org-1" as never, 2);

		expect(result).toEqual({
			success: true,
			newQuantity: 2,
			cancelAtPeriodEnd: false,
		});
		expect(mockStripe.subscriptions.update).toHaveBeenNthCalledWith(
			1,
			"sub_1",
			{ cancel_at_period_end: false },
		);
		expect(mockStripe.subscriptions.update).toHaveBeenNthCalledWith(
			2,
			"sub_1",
			{
				items: [{ id: "si_1", quantity: 2 }],
				payment_behavior: "pending_if_incomplete",
				proration_behavior: "always_invoice",
			},
		);
		expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(2);
	});

	it("restores scheduled cancellation when a seat increase fails", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 1 }],
			},
		});
		mockStripe.subscriptions.update
			.mockResolvedValueOnce({ id: "sub_1", pending_update: null })
			.mockRejectedValueOnce(new Error("card declined"));
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await expect(updateSeatQuantity("org-1" as never, 2)).rejects.toThrow(
			"card declined",
		);
		expect(mockStripe.subscriptions.update).toHaveBeenNthCalledWith(
			1,
			"sub_1",
			{
				cancel_at_period_end: false,
			},
		);
		expect(mockStripe.subscriptions.update).toHaveBeenNthCalledWith(
			3,
			"sub_1",
			{
				cancel_at_period_end: true,
			},
		);
		expect(mockDb.set).not.toHaveBeenCalled();
	});

	it("restores scheduled cancellation when added seats stay pending", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 1 }],
			},
		});
		mockStripe.subscriptions.update
			.mockResolvedValueOnce({ id: "sub_1", pending_update: null })
			.mockResolvedValueOnce({
				id: "sub_1",
				pending_update: { expires_at: 123 },
			});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await expect(
			updateSeatQuantity("org-1" as never, 2),
		).resolves.toMatchObject({
			success: false,
			message: expect.stringContaining("awaiting payment"),
		});
		expect(mockStripe.subscriptions.update).toHaveBeenNthCalledWith(
			3,
			"sub_1",
			{
				cancel_at_period_end: true,
			},
		);
	});

	it("restores scheduled cancellation without undoing the committed Stripe change when the local write fails", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 1 }],
			},
		});
		mockDb.set.mockImplementation(() => {
			throw new Error("db down");
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await expect(
			updateSeatQuantity("org-1" as never, 2),
		).resolves.toMatchObject({
			success: false,
			message: expect.stringContaining("your scheduled cancellation was kept"),
		});
		expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(3);
		expect(mockStripe.subscriptions.update).toHaveBeenNthCalledWith(
			3,
			"sub_1",
			{
				cancel_at_period_end: true,
			},
		);
	});

	it("reports when neither the local save nor the cancellation restore succeeded", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 1 }],
			},
		});
		mockStripe.subscriptions.update
			.mockResolvedValueOnce({ id: "sub_1", pending_update: null })
			.mockResolvedValueOnce({ id: "sub_1", pending_update: null })
			.mockRejectedValueOnce(new Error("restore failed"));
		mockDb.set.mockImplementation(() => {
			throw new Error("db down");
		});
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await expect(
			updateSeatQuantity("org-1" as never, 2),
		).resolves.toMatchObject({
			success: false,
			message: expect.stringContaining(
				"couldn't sync the change or keep your scheduled cancellation",
			),
		});
	});

	it("does not claim cancellation remains when restore fails", async () => {
		mockSeatLookup({ currentQuantity: 1 });
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			cancel_at_period_end: true,
			items: {
				data: [{ id: "si_1", quantity: 1 }],
			},
		});
		mockStripe.subscriptions.update
			.mockResolvedValueOnce({ id: "sub_1", pending_update: null })
			.mockRejectedValueOnce(new Error("card declined"))
			.mockRejectedValueOnce(new Error("restore failed"));
		const { updateSeatQuantity } = await import(
			"@/actions/organization/update-seat-quantity"
		);

		await expect(
			updateSeatQuantity("org-1" as never, 2),
		).resolves.toMatchObject({
			success: false,
			message: expect.stringContaining("keep your scheduled cancellation"),
		});
	});
});
