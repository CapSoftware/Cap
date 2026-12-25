import { getCurrentUser } from "@cap/database/auth/session";
import { serverEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import type { Metadata } from "next";
import { redirect } from "next/navigation";
import { preconnect } from "react-dom";
import { getCapFridayOffer } from "@/actions/billing/cap-friday";
import {
	type CreateCheckoutResult,
	createProCheckout,
} from "@/actions/billing/checkout";
import { getCurrentPlan } from "@/actions/billing/current-plan";
import { CheckoutView } from "@/components/pages/checkout/CheckoutView";
import { ManagePlan } from "@/components/pages/checkout/ManagePlan";
import { capFridayLive, isCapFridayCode } from "@/lib/checkout/cap-friday";
import { customCheckoutEnabled } from "@/lib/checkout/enabled";
import {
	type CheckoutEnvironment,
	isCheckoutPlan,
	isYearlyOnlyPromotion,
	parseCheckoutSeats,
	parseCheckoutSource,
	parsePromotionCode,
	planPriceId,
} from "@/lib/checkout/plans";

export const dynamic = "force-dynamic";

export const metadata: Metadata = {
	title: "Checkout | Cap",
	robots: { index: false, follow: false },
};

const first = (value: string | string[] | undefined) =>
	Array.isArray(value) ? value[0] : value;

export default async function CheckoutPage(props: {
	searchParams: Promise<{
		plan?: string | string[];
		seats?: string | string[];
		onboarding?: string | string[];
		promo?: string | string[];
		source?: string | string[];
	}>;
}) {
	const [searchParams, user] = await Promise.all([
		props.searchParams,
		getCurrentUser(),
	]);
	const publishableKey = serverEnv().STRIPE_PUBLISHABLE_KEY;

	if (!publishableKey || !customCheckoutEnabled()) redirect("/pricing");
	const seats = parseCheckoutSeats(first(searchParams.seats));
	const requestedPlan = first(searchParams.plan);

	// A paused plan is resumed from billing settings; a new checkout would
	// be refused because the paused subscription is still live in Stripe.
	if (user?.stripeSubscriptionStatus === "paused") {
		redirect("/dashboard/settings/organization/billing");
	}

	if (user && userIsPro(user)) {
		const promo = parsePromotionCode(first(searchParams.promo));
		const [plan, capFriday] = await Promise.all([
			getCurrentPlan(),
			isCapFridayCode(promo) && capFridayLive()
				? getCapFridayOffer()
				: Promise.resolve(null),
		]);
		return (
			<ManagePlan
				plan={plan}
				requestedSeats={seats}
				requestedYearly={requestedPlan === "yearly"}
				capFriday={capFriday}
			/>
		);
	}

	const promo = parsePromotionCode(first(searchParams.promo));
	const plan = isYearlyOnlyPromotion(promo)
		? "yearly"
		: isCheckoutPlan(requestedPlan)
			? requestedPlan
			: "monthly";
	const onboarding = first(searchParams.onboarding) === "1" && Boolean(user);
	const source = parseCheckoutSource(first(searchParams.source));
	const environment: CheckoutEnvironment =
		serverEnv().VERCEL_ENV === "production" ? "production" : "development";

	// Not awaited: the page streams straight away and the session arrives in
	// the same response, instead of a second request after hydration.
	const session = createProCheckout({ plan, seats, onboarding, source }).catch(
		(): CreateCheckoutResult => ({ ok: false, reason: "unavailable" }),
	);
	preconnect("https://js.stripe.com");

	return (
		<CheckoutView
			session={session}
			publishableKey={publishableKey}
			email={user?.email ?? null}
			plan={plan}
			seats={seats}
			onboarding={onboarding}
			source={source}
			promo={promo}
			priceIds={{
				monthly: planPriceId("monthly", environment),
				yearly: planPriceId("yearly", environment),
			}}
		/>
	);
}
