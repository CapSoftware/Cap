import { getCurrentUser } from "@cap/database/auth/session";
import { buildEnv, serverEnv } from "@cap/env";
import { classNames } from "@cap/utils/helpers";
import { Check } from "lucide-react";
import type { Metadata } from "next";
import Link from "next/link";
import { redirect } from "next/navigation";
import {
	PlanFeatures,
	PlanHeading,
} from "@/components/pages/checkout/CheckoutForm";
import { CARD, CheckoutShell } from "@/components/pages/checkout/CheckoutShell";
import { SwitchAccountButton } from "@/components/pages/checkout/SwitchAccountButton";
import { BTN_PRIMARY } from "@/components/pages/HomeTwo/theme";
import {
	type CheckoutEnvironment,
	checkoutPath,
	parseCheckoutSource,
	planForPriceId,
} from "@/lib/checkout/plans";
import { type CheckoutSession, checkoutStripe } from "@/lib/checkout/stripe";

export const dynamic = "force-dynamic";

export const metadata: Metadata = {
	title: "Checkout | Cap",
	robots: { index: false, follow: false },
};

async function loadSession(sessionId: string | undefined) {
	if (!sessionId?.startsWith("cs_")) return null;
	try {
		const session = await checkoutStripe().checkout.sessions.retrieve(
			sessionId,
			{ expand: ["line_items", "invoice", "subscription", "payment_intent"] },
		);
		return session.metadata?.checkoutUi === "elements" ? session : null;
	} catch (error) {
		if (
			error instanceof Error &&
			"code" in error &&
			error.code === "resource_missing"
		)
			return null;
		console.error("Failed to load completed checkout session:", error);
		return "unavailable" as const;
	}
}

const supportHref = "mailto:hello@cap.so?subject=Checkout%20payment";

const retryPath = (session: CheckoutSession) => {
	const environment: CheckoutEnvironment =
		serverEnv().VERCEL_ENV === "production" ? "production" : "development";
	const lineItem = session.line_items?.data[0];
	return checkoutPath({
		plan: planForPriceId(lineItem?.price?.id, environment) ?? "monthly",
		seats: lineItem?.quantity ?? 1,
		onboarding: session.metadata?.isOnBoarding === "true",
		source: parseCheckoutSource(session.metadata?.checkoutSource),
	});
};

export default async function CheckoutCompletePage(props: {
	searchParams: Promise<{ session_id?: string | string[] }>;
}) {
	if (buildEnv.NEXT_PUBLIC_IS_CAP !== "true") redirect("/pricing");

	const searchParams = await props.searchParams;
	const sessionId = Array.isArray(searchParams.session_id)
		? searchParams.session_id[0]
		: searchParams.session_id;
	const [session, user] = await Promise.all([
		loadSession(sessionId),
		getCurrentUser(),
	]);

	if (!session || !sessionId) redirect("/pricing");

	const statusHref = `/checkout/complete?${new URLSearchParams({ session_id: sessionId })}`;
	if (session === "unavailable") {
		return (
			<CheckoutShell
				title="We couldn't check your payment"
				subtitle="Check again before making another purchase."
				summary={<PlanFeatures />}
			>
				<a href={statusHref} className={classNames(BTN_PRIMARY, "w-full")}>
					Check payment status
				</a>
			</CheckoutShell>
		);
	}

	const paid =
		session.status === "complete" &&
		(session.payment_status === "paid" ||
			session.payment_status === "no_payment_required");
	const customerId =
		typeof session.customer === "string"
			? session.customer
			: session.customer?.id;
	const ownsSession =
		user &&
		(session.metadata?.dubCustomerId === user.id ||
			(!session.metadata?.dubCustomerId &&
				customerId &&
				user.stripeCustomerId === customerId));
	const invoice = typeof session.invoice === "string" ? null : session.invoice;
	const subscription =
		typeof session.subscription === "string" ? null : session.subscription;
	const intent =
		typeof session.payment_intent === "string" ? null : session.payment_intent;
	const payable =
		invoice?.status === "open" || invoice?.status === "uncollectible";
	const ended =
		subscription?.status === "canceled" ||
		subscription?.status === "incomplete_expired";
	const unlinkedGuest =
		payable &&
		!ownsSession &&
		user &&
		!session.metadata?.dubCustomerId &&
		session.metadata?.guestCheckout === "true" &&
		!!user.email &&
		user.email.toLowerCase() === session.customer_details?.email?.toLowerCase();
	const needsHelp =
		(payable && ended) ||
		(unlinkedGuest && invoice?.status === "uncollectible") ||
		(invoice?.status === "void" && !!session.subscription && !ended);
	const failed =
		!payable &&
		!needsHelp &&
		(ended || invoice?.status === "void" || intent?.status === "canceled");
	const invoiceLogin = `/login?${new URLSearchParams({ next: statusHref })}`;
	const unconfirmed = session.status === "complete" && !paid && !failed;
	const paymentUrl =
		ownsSession && payable && !needsHelp ? invoice.hosted_invoice_url : null;

	if (paid && ownsSession) {
		redirect(
			session.metadata?.isOnBoarding === "true"
				? `/dashboard/settings/organization?upgrade=true&session_id=${session.id}`
				: `/dashboard/caps?upgrade=true&session_id=${session.id}`,
		);
	}

	const email = session.customer_details?.email ?? null;
	const lineItem = session.line_items?.data[0];
	const seats = lineItem?.quantity ?? 1;
	const loginHref = `/login?${new URLSearchParams({
		next: `/dashboard/caps?upgrade=true&session_id=${session.id}`,
		...(email ? { email } : {}),
	}).toString()}`;

	const yearly = lineItem?.price?.recurring?.interval === "year";
	const state = paid
		? {
				title: "You're on Cap Pro",
				subtitle: "Thanks for supporting Cap. Your workspace is ready.",
			}
		: unconfirmed
			? {
					title: "Payment not confirmed",
					subtitle:
						"Your payment may still be processing or may need attention.",
				}
			: {
					title: "Your payment didn't go through",
					subtitle: "Check your payment method before trying again.",
				};

	return (
		<CheckoutShell
			title={state.title}
			subtitle={state.subtitle}
			summary={
				<>
					<PlanHeading tag={paid ? "Paid" : "Cap Pro"} />
					<dl className="mt-6 flex flex-col gap-2.5 border-t border-[#E1E7EE] pt-5 text-[14px]">
						<div className="flex items-baseline justify-between gap-4">
							<dt className="text-[rgba(17,17,17,0.66)]">Seats</dt>
							<dd className="tabular-nums">
								{seats} {seats === 1 ? "seat" : "seats"}
							</dd>
						</div>
						<div className="flex items-baseline justify-between gap-4">
							<dt className="text-[rgba(17,17,17,0.66)]">Billing</dt>
							<dd>{yearly ? "Yearly" : "Monthly"}</dd>
						</div>
						{email ? (
							<div className="flex items-baseline justify-between gap-4">
								<dt className="text-[rgba(17,17,17,0.66)]">Receipts to</dt>
								<dd className="truncate">{email}</dd>
							</div>
						) : null}
					</dl>
					<PlanFeatures />
				</>
			}
		>
			<div className={classNames(CARD, "flex flex-col gap-6")}>
				{paid ? (
					<>
						<span className="grid size-11 place-items-center rounded-full bg-[#E1EFFE] text-[#3D77C2]">
							<Check className="size-5" strokeWidth={2.25} />
						</span>
						<div>
							<h2 className="text-[22px] font-normal leading-[1.1] tracking-[-0.02em]">
								Sign in to get started
							</h2>
							<p className="mt-2.5 text-[15px] leading-[1.5] text-[rgba(17,17,17,0.66)]">
								{email
									? `Your Cap account uses ${email}. Sign in with it to start recording and sharing.`
									: "Sign in with the email you paid with to start recording and sharing."}
							</p>
						</div>
						{user ? (
							<SwitchAccountButton
								loginHref={loginHref}
								className={classNames(BTN_PRIMARY, "w-full")}
							/>
						) : (
							<Link
								href={loginHref}
								className={classNames(BTN_PRIMARY, "w-full")}
							>
								Sign in to Cap
							</Link>
						)}
					</>
				) : unconfirmed ? (
					<div>
						<h2 className="text-[22px] font-normal leading-[1.1] tracking-[-0.02em]">
							Check this payment before trying again
						</h2>
						<p className="mt-2.5 mb-4 text-[15px] leading-[1.5] text-[rgba(17,17,17,0.66)]">
							{needsHelp
								? "Contact support to check this invoice and restore access before paying or starting another subscription."
								: unlinkedGuest
									? "Your invoice may take a moment to appear on your account. Check again shortly."
									: "If the payment failed, use the invoice or the link in your payment email to retry it."}
						</p>
						<a
							href={needsHelp ? supportHref : paymentUrl || statusHref}
							className={classNames(BTN_PRIMARY, "w-full")}
						>
							{needsHelp
								? "Contact support"
								: paymentUrl
									? "View invoice"
									: "Check payment status"}
						</a>
						{payable &&
							!needsHelp &&
							!ownsSession &&
							(unlinkedGuest ? (
								<a href={supportHref} className="mt-4 block text-center">
									Contact support
								</a>
							) : user ? (
								<SwitchAccountButton
									loginHref={invoiceLogin}
									className="mt-4 w-full"
								/>
							) : (
								<Link href={invoiceLogin} className="mt-4 block text-center">
									Sign in to view invoice
								</Link>
							))}
					</div>
				) : (
					<>
						<div>
							<h2 className="text-[22px] font-normal leading-[1.1] tracking-[-0.02em]">
								{session.status === "expired"
									? "This checkout has expired"
									: "Try another payment method"}
							</h2>
							<p className="mt-2.5 text-[15px] leading-[1.5] text-[rgba(17,17,17,0.66)]">
								You can try again with the same card or a different one.
							</p>
						</div>
						<Link
							href={retryPath(session)}
							className={classNames(BTN_PRIMARY, "w-full")}
						>
							Try again
						</Link>
					</>
				)}
			</div>
		</CheckoutShell>
	);
}
