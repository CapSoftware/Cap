import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import type { SubscriptionDetails } from "@/actions/organization/get-subscription-details";
import { BillingSummaryCard } from "@/app/(org)/dashboard/settings/organization/components/BillingSummaryCard";

vi.mock("@/app/(org)/dashboard/Contexts", () => ({
	useDashboardContext: () => ({
		activeOrganization: { organization: { id: "org" } },
	}),
}));
vi.mock("next/navigation", () => ({ useRouter: () => ({}) }));
vi.mock("@/actions/billing/cancel-flow", () => ({}));
vi.mock("@/actions/organization/manage-billing", () => ({}));
vi.mock("@/actions/organization/get-subscription-details", () => ({}));
vi.mock("@/app/utils/analytics", () => ({}));
vi.mock("@cap/ui", () => ({ Button: () => null }));
vi.mock("@cap/utils", async () => await import("@cap/utils/helpers"));
vi.mock(
	"@/app/(org)/dashboard/settings/organization/components/CancelPlanDialog",
	() => ({}),
);

function render(overrides: Partial<SubscriptionDetails>) {
	const client = new QueryClient();
	client.setQueryData<SubscriptionDetails>(["subscription-details", "org"], {
		planName: "Cap Pro",
		status: "active",
		billingInterval: "year",
		pricePerSeat: 11.5,
		currentQuantity: 3,
		currentPeriodEnd: 1800000000,
		currency: "gbp",
		cancelAtPeriodEnd: false,
		collectionPaused: false,
		canSwitchToYearly: false,
		pause: null,
		...overrides,
	});
	const html = renderToStaticMarkup(
		<QueryClientProvider client={client}>
			<BillingSummaryCard />
		</QueryClientProvider>,
	);
	client.clear();
	return html;
}

it("shows the annual plan total and per-seat cost for the full billing period", () => {
	const html = render({});
	expect(html).toContain("£414.00 per year");
	expect(html).toContain("3 seats at £138.00 each");
	expect(html).not.toContain("/mo");
	expect(html).toContain("Next billing date");
});

it("keeps monthly totals and cancellation dates distinct", () => {
	const html = render({
		billingInterval: "month",
		currentQuantity: 1,
		cancelAtPeriodEnd: true,
	});
	expect(html).toContain("£11.50 per month");
	expect(html).toContain("1 seat");
	expect(html).toContain("Your subscription ends on");
	expect(html).not.toContain("Next billing date");
});
