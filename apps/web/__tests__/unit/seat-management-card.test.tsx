// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SeatManagementCard } from "@/app/(org)/dashboard/settings/organization/components/SeatManagementCard";

import { SeatRequestsCard } from "@/app/(org)/dashboard/settings/organization/components/SeatRequestsCard";

const mocks = vi.hoisted(() => ({
	refresh: vi.fn(),
	preview: vi.fn(),
	update: vi.fn(),
	approve: vi.fn(),
	toast: { success: vi.fn(), error: vi.fn() },
}));

vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: mocks.refresh }),
}));
vi.mock("sonner", () => ({ toast: mocks.toast }));
vi.mock("@cap/env", () => ({ buildEnv: { NEXT_PUBLIC_IS_CAP: true } }));
vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		user: { id: "owner" },
		activeOrganization: {
			organization: { id: "org-a", ownerId: "owner" },
			inviteQuota: 4,
			ownerIsPro: true,
			members: Array.from({ length: 4 }, (_, id) => ({ id, hasProSeat: true })),
		},
	}),
}));
vi.mock("@/actions/organization/seat-requests", () => ({
	approveSeatRequest: mocks.approve,
	declineSeatRequest: vi.fn(),
	getSeatRequests: vi.fn(),
}));
vi.mock("@/actions/organization/signed-baa", () => ({
	getSignedBaaStatus: async () => null,
}));
vi.mock("@/actions/organization/update-seat-quantity", () => ({
	previewSeatChange: mocks.preview,
	updateSeatQuantity: mocks.update,
}));
vi.mock("@/app/(org)/dashboard/_components/ConfirmationDialog", () => ({
	ConfirmationDialog: () => null,
}));
vi.mock("@number-flow/react", () => ({
	default: ({ value }: { value: number }) => <span>{value}</span>,
}));
vi.mock("@cap/ui", () => ({
	Button: ({ children, onClick, disabled }: ComponentProps<"button">) => (
		<button type="button" onClick={onClick} disabled={disabled}>
			{children}
		</button>
	),
}));

let root: Root;
let host: HTMLDivElement;
let client: QueryClient;

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.preview.mockResolvedValue({
		success: true,
		proratedAmount: 1200,
		currency: "usd",
		currentQuantity: 4,
		newQuantity: 5,
	});
	client = new QueryClient({
		defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
	});
	host = document.createElement("div");
	root = createRoot(host);
});

afterEach(() => {
	act(() => root.unmount());
	client.clear();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const confirmButton = () =>
	Array.from(host.querySelectorAll("button")).find(
		(button) => button.textContent === "Confirm",
	);

async function previewFifthSeat() {
	await act(async () => {
		root.render(
			<QueryClientProvider client={client}>
				<SeatManagementCard />
			</QueryClientProvider>,
		);
	});
	const add = host.querySelector<HTMLButtonElement>(
		'[aria-label="Add a seat"]',
	);
	if (!add) throw new Error("Missing Add a seat button");
	await act(async () => add.click());
	expect(confirmButton()?.disabled).toBe(true);
	await act(async () => vi.advanceTimersByTimeAsync(500));
	await act(async () => vi.advanceTimersByTimeAsync(0));
	expect(mocks.preview).toHaveBeenCalledWith("org-a", 5);
}

async function confirmFifthSeat() {
	await previewFifthSeat();
	expect(host.textContent).toContain("$12.00");
	const confirm = confirmButton();
	if (!confirm) throw new Error("Missing Confirm button");
	await act(async () => confirm.click());
	await act(async () => vi.advanceTimersByTimeAsync(0));
	expect(mocks.update).toHaveBeenCalledExactlyOnceWith("org-a", 5);
}

const pendingPayment = {
	success: false,
	message: "Finish your payment.",
	paymentUrl: "https://invoice.stripe.com/i/example",
};

function expectPaymentLink() {
	const notice = host.querySelector('[role="alert"]');
	expect(notice?.textContent).toContain(pendingPayment.message);
	expect(notice?.querySelector("a")).toBeNull();
	const open = vi.spyOn(window, "open").mockReturnValue(null);
	const payment = notice?.querySelector("button");
	expect(payment?.textContent).toContain("Complete payment on Stripe");
	payment?.click();
	expect(open).toHaveBeenCalledExactlyOnceWith(
		pendingPayment.paymentUrl,
		"_blank",
		"noopener,noreferrer",
	);
	expect(host.innerHTML).not.toContain(pendingPayment.paymentUrl);
	expect(confirmButton()).toBeUndefined();
	expect(mocks.toast.success).not.toHaveBeenCalled();
}

describe("SeatManagementCard", () => {
	it("shows a previously pending invoice without submitting a seat change", async () => {
		mocks.preview.mockResolvedValue(pendingPayment);

		await previewFifthSeat();

		expectPaymentLink();
		expect(mocks.update).not.toHaveBeenCalled();
	});

	it("offers the new invoice when payment is still pending after confirmation", async () => {
		mocks.update.mockResolvedValue(pendingPayment);

		await confirmFifthSeat();

		expectPaymentLink();
	});

	it("shows billing guidance without a payment link for a different pending plan change", async () => {
		const message = "Another plan change is awaiting payment.";
		mocks.update.mockResolvedValue({ success: false, message });

		await confirmFifthSeat();

		expect(host.querySelector('[role="alert"]')?.textContent).toContain(
			message,
		);
		expect(host.querySelector('[role="alert"] button')).toBeNull();
		expect(confirmButton()).toBeUndefined();
		expect(mocks.toast.success).not.toHaveBeenCalled();
	});

	it("asks the owner to refresh if the server response is lost", async () => {
		mocks.update.mockRejectedValue(
			Object.assign(new Error("Minified React error #441"), {
				digest: "private-digest",
			}),
		);

		await confirmFifthSeat();

		expect(mocks.toast.error).toHaveBeenCalledWith(
			expect.stringMatching(/refresh/i),
		);
		expect(host.textContent).not.toMatch(/Minified React|441|private-digest/);
		expect(mocks.toast.error.mock.calls.flat().join(" ")).not.toMatch(
			/Minified React|441|private-digest/,
		);
		expect(mocks.toast.success).not.toHaveBeenCalled();
	});

	it("confirms the fifth seat and refreshes the organization after payment", async () => {
		mocks.update.mockResolvedValue({
			success: true,
			newQuantity: 5,
			cancelAtPeriodEnd: false,
		});

		await confirmFifthSeat();

		expect(mocks.toast.success).toHaveBeenCalledWith(
			"Seat quantity updated to 5",
		);
		expect(mocks.toast.error).not.toHaveBeenCalled();
		expect(mocks.refresh).toHaveBeenCalledOnce();
	});
});

describe("SeatRequestsCard", () => {
	it("offers the paid spare seat instead of quoting another seat after payment", async () => {
		const queryKey = ["seat-requests", "org-a"];
		const pendingRequest = {
			available: true,
			canAddSeats: true,
			seatQuantity: 4,
			spareSeats: 0,
			requests: [
				{
					id: "request",
					name: "Member",
					email: "member@example.com",
					requestedAt: new Date(),
				},
			],
		};
		client.setQueryData(queryKey, pendingRequest);
		mocks.preview.mockResolvedValue(pendingPayment);
		const approveButton = () =>
			Array.from(host.querySelectorAll("button")).find(
				(button) => button.textContent === "Approve",
			);
		await act(async () =>
			root.render(
				<QueryClientProvider client={client}>
					<SeatRequestsCard />
				</QueryClientProvider>,
			),
		);
		await act(async () => approveButton()?.click());
		await act(async () => vi.advanceTimersByTimeAsync(0));
		expectPaymentLink();
		expect(mocks.approve).not.toHaveBeenCalled();

		await act(async () => {
			client.setQueryData(queryKey, {
				...pendingRequest,
				seatQuantity: 5,
				spareSeats: 1,
			});
			await vi.advanceTimersByTimeAsync(0);
		});

		expect(host.querySelector('[role="alert"]')).toBeNull();
		expect(approveButton()?.disabled).toBe(false);
		expect(mocks.preview).toHaveBeenCalledExactlyOnceWith("org-a", 5);
		expect(host.textContent).not.toContain("Add seat and approve");
	});
});
