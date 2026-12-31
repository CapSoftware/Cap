import { createElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import CheckoutCompletePage from "@/app/(site)/checkout/complete/page";

const retrieve = vi.hoisted(() => vi.fn());
vi.mock("@/lib/checkout/stripe", () => ({
	checkoutStripe: () => ({ checkout: { sessions: { retrieve } } }),
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({ VERCEL_ENV: "production" }),
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({
		id: "user",
		email: "guest@example.com",
		stripeCustomerId: "cus_buyer",
	}),
}));
vi.mock("next/navigation", () => ({
	redirect: (url: string) => {
		throw new Error(url);
	},
}));
vi.mock("@/components/pages/checkout/CheckoutForm", () => ({
	PlanFeatures: () => null,
	PlanHeading: () => null,
}));
vi.mock("@/components/pages/checkout/CheckoutShell", () => ({
	CARD: "",
	CheckoutShell: ({
		title,
		children,
	}: {
		title: string;
		children: ReactNode;
	}) => createElement("div", null, title, children),
}));
vi.mock("@/components/pages/checkout/SwitchAccountButton", () => ({
	SwitchAccountButton: () => "Switch account",
}));
vi.mock("@/components/pages/HomeTwo/theme", () => ({ BTN_PRIMARY: "" }));

const session = {
	id: "cs_test",
	status: "complete",
	payment_status: "unpaid",
	metadata: { checkoutUi: "elements", guestCheckout: "true" },
};
async function render() {
	return renderToStaticMarkup(
		await CheckoutCompletePage({
			searchParams: Promise.resolve({ session_id: session.id }),
		}),
	);
}
describe("checkout verification", () => {
	it("keeps transient failures on the same session", async () => {
		retrieve.mockRejectedValueOnce(new Error("timeout"));
		expect(await render()).toContain(
			'href="/checkout/complete?session_id=cs_test"',
		);
	});
	it("offers a retry when a delayed checkout failed", async () => {
		retrieve.mockResolvedValueOnce({
			...session,
			subscription: { status: "incomplete_expired" },
		});
		expect(await render()).toContain("Try again");
	});
	it("keeps an open invoice available without starting another subscription", async () => {
		retrieve.mockResolvedValueOnce({
			...session,
			customer: "cus_buyer",
			invoice: {
				status: "open",
				hosted_invoice_url: "https://invoice.stripe.com/i/123",
			},
		});
		const html = await render();
		expect(html).toContain("View invoice");
		expect(html).not.toContain("Try again");
	});
	it("recognizes a guest account linked by the webhook", async () => {
		retrieve.mockResolvedValueOnce({
			...session,
			customer: "cus_buyer",
			payment_status: "paid",
		});
		await expect(render()).rejects.toThrow(
			"/dashboard/caps?upgrade=true&session_id=cs_test",
		);
	});
	it("keeps other customers on the switch account screen", async () => {
		retrieve.mockResolvedValueOnce({
			...session,
			customer: "cus_other",
			payment_status: "paid",
		});
		expect(await render()).toContain("Switch account");
	});
});

it("keeps an active subscription with a void invoice out of checkout", async () => {
	retrieve.mockResolvedValueOnce({
		...session,
		subscription: { status: "active" },
		invoice: { status: "void" },
	});
	const html = await render();
	expect(html).toContain("Contact support");
	expect(html).not.toContain("Try again");
});
it.each(["open", "uncollectible"])(
	"allows switching accounts without exposing an %s invoice",
	async (status) => {
		retrieve.mockResolvedValueOnce({
			...session,
			customer: "cus_other",
			invoice: {
				status,
				hosted_invoice_url: "https://invoice.stripe.com/secret",
			},
		});
		const html = await render();
		expect(html).toContain("Switch account");
		expect(html).not.toContain("Try again");
		expect(html).not.toContain("https://invoice.stripe.com/secret");
	},
);

it.each([
	{ customer: "cus_buyer", subscription: { status: "canceled" } },
	{
		customer: "cus_unlinked",
		customer_details: { email: "Guest@example.com" },
	},
])(
	"routes unresolved balances to support without exposing the invoice",
	async (details) => {
		retrieve.mockResolvedValueOnce({
			...session,
			...details,
			invoice: {
				status: "open",
				hosted_invoice_url: "https://invoice.stripe.com/secret",
			},
		});
		const html = await render();
		expect(html).toContain("Contact support");
		expect(html).not.toContain("Switch account");
		expect(html).not.toContain("https://invoice.stripe.com/secret");
	},
);
