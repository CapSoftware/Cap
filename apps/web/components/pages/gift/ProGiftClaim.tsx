"use client";

import { classNames } from "@cap/utils/helpers";
import Link from "next/link";
import { signOut } from "next-auth/react";
import { useRef, useState } from "react";
import { acceptProGift } from "@/actions/billing/pro-gift";
import { trackEvent } from "@/app/utils/analytics";
import { BTN_PRIMARY, BTN_SECONDARY } from "@/components/pages/HomeTwo/theme";
import { fireConfetti } from "@/components/pages/redeem/confetti";
import { GiftShell, NOTE, Panel } from "@/components/pages/redeem/GiftShell";
import type { CheckoutPlan } from "@/lib/checkout/plans";
import type { ProGiftView } from "@/lib/checkout/pro-gift";
import { ProGiftCard } from "./ProGiftCard";

const AMOUNT: Record<CheckoutPlan, string> = {
	monthly: "a month",
	yearly: "a year",
};

const endDate = (seconds: number) =>
	new Date(seconds * 1000).toLocaleDateString("en-US", {
		month: "long",
		day: "numeric",
		year: "numeric",
		timeZone: "UTC",
	});

const heading = (view: ProGiftView) => {
	switch (view.status) {
		case "claimable":
			return {
				title: "Someone gave you Cap Pro",
				body: `It's ${AMOUNT[view.plan]} of Cap Pro, already paid for. Unlimited cloud sharing, Cap AI and team workspaces.`,
			};
		case "yours":
			return {
				title: "Cap Pro is yours",
				body: `It's on now and lasts until ${endDate(view.endsAt)}. You won't be charged.`,
			};
		case "already_pro":
			return {
				title: "You already have Cap Pro",
				body: "This gift is still good. Claim it when your plan ends, use another account, or pass the link on to someone else.",
			};
		case "paused":
			return {
				title: "Your Cap Pro plan is paused",
				body: "This gift is still good. Claim it once that plan has ended, use another account, or pass the link on to someone else.",
			};
		case "claimed":
			return {
				title: "This gift has been claimed",
				body: "A gift link works once. If you claimed it, sign in with the account you used.",
			};
		case "refunded":
			return {
				title: "This gift is no longer available",
				body: "The payment for it was returned. Ask the person who sent it to you.",
			};
		case "not_found":
			return {
				title: "This link doesn't open a gift",
				body: "Check that you have the whole link, or ask the person who sent it to share it again.",
			};
		case "rate_limited":
			return {
				title: "Too many attempts",
				body: "Wait a few minutes, then open the link again. Your gift is safe.",
			};
		case "unavailable":
			return {
				title: "We couldn't open your gift",
				body: "Your gift is safe. Try the link again in a moment, or email hello@cap.so.",
			};
	}
};

const SwitchAccount = ({ loginHref }: { loginHref: string }) => {
	const [pending, setPending] = useState(false);
	return (
		<button
			type="button"
			disabled={pending}
			onClick={() => {
				setPending(true);
				void signOut({ callbackUrl: loginHref });
			}}
			className="cursor-pointer underline decoration-[rgba(17,17,17,0.25)] underline-offset-[3px] transition-colors duration-200 hover:text-[#111111] hover:decoration-[#111111]"
		>
			{pending ? "Signing out..." : "Use another account"}
		</button>
	);
};

export const ProGiftClaim = ({
	code,
	initialView,
	email,
	loginHref,
}: {
	code: string;
	initialView: ProGiftView;
	email: string | null;
	loginHref: string;
}) => {
	const [view, setView] = useState(initialView);
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState<string | null>(null);
	const cardRef = useRef<HTMLDivElement | null>(null);
	const { title, body } = heading(view);

	const claim = async () => {
		setBusy(true);
		setError(null);
		const result = await acceptProGift(code).catch(
			() => ({ status: "unavailable" }) as const,
		);
		trackEvent("pro_gift_claim", { result: result.status });
		if (result.status === "signed_out") {
			window.location.href = loginHref;
			return;
		}
		setBusy(false);
		if (result.status === "unavailable" || result.status === "rate_limited") {
			setError(
				result.status === "rate_limited"
					? "Too many attempts. Wait a few minutes and try again."
					: "We couldn't claim your gift. Try again in a moment, or email hello@cap.so.",
			);
			return;
		}
		setView(result);
		if (result.status === "yours") void fireConfetti(cardRef.current);
	};

	const panel = (() => {
		switch (view.status) {
			case "claimable":
				return email ? (
					<Panel>
						<button
							type="button"
							onClick={claim}
							disabled={busy}
							className={classNames(
								BTN_PRIMARY,
								"w-full cursor-pointer disabled:cursor-not-allowed disabled:opacity-60",
							)}
						>
							<span className="relative">
								{busy ? "Claiming..." : "Claim Cap Pro"}
							</span>
						</button>
						{error ? (
							<p
								role="alert"
								className="mt-3 text-[13.5px] leading-[1.45] text-[#B4321F]"
							>
								{error}
							</p>
						) : null}
						<p className={classNames(NOTE, "mt-5 break-words")}>
							It goes to {email}. <SwitchAccount loginHref={loginHref} />
						</p>
					</Panel>
				) : (
					<Panel>
						<Link
							href={loginHref}
							className={classNames(BTN_PRIMARY, "w-full")}
						>
							<span className="relative">Sign in to claim it</span>
						</Link>
						<p className={classNames(NOTE, "mt-5")}>
							New to Cap? Signing in creates your account. You don't need a
							card.
						</p>
					</Panel>
				);
			case "yours":
				return (
					<Panel>
						<div className="grid gap-2.5">
							<Link
								href="/dashboard/caps"
								className={classNames(BTN_PRIMARY, "w-full")}
							>
								<span className="relative">Go to your dashboard</span>
							</Link>
							<Link
								href="/download"
								className={classNames(BTN_SECONDARY, "w-full")}
							>
								Download Cap
							</Link>
						</div>
						<p className={classNames(NOTE, "mt-5")}>
							Already have the app? Sign in there with the same account and Cap
							Pro is on.
						</p>
					</Panel>
				);
			case "already_pro":
			case "paused":
				return (
					<Panel>
						<Link
							href={
								view.status === "paused"
									? "/dashboard/settings/organization/billing"
									: "/dashboard/caps"
							}
							className={classNames(BTN_PRIMARY, "w-full")}
						>
							<span className="relative">
								{view.status === "paused"
									? "Go to billing"
									: "Go to your dashboard"}
							</span>
						</Link>
						{email ? (
							<p className={classNames(NOTE, "mt-5 break-words")}>
								You're signed in as {email}.{" "}
								<SwitchAccount loginHref={loginHref} />
							</p>
						) : null}
					</Panel>
				);
			case "claimed":
				return (
					<Panel>
						{email ? (
							<p className="text-[14.5px] leading-[1.55] text-[rgba(17,17,17,0.72)]">
								You're signed in as {email}.{" "}
								<SwitchAccount loginHref={loginHref} />
							</p>
						) : (
							<Link
								href={loginHref}
								className={classNames(BTN_PRIMARY, "w-full")}
							>
								<span className="relative">Sign in to Cap</span>
							</Link>
						)}
					</Panel>
				);
			default:
				return (
					<Panel>
						<Link href="/" className={classNames(BTN_SECONDARY, "w-full")}>
							Go to Cap
						</Link>
					</Panel>
				);
		}
	})();

	return (
		<GiftShell
			title={title}
			body={body}
			card={
				<div ref={cardRef}>
					<ProGiftCard
						wrapped={view.status !== "yours" && view.status !== "claimed"}
						plan={"plan" in view ? view.plan : null}
						owner={
							view.status === "claimed" ? "Someone else" : (email ?? "You")
						}
					/>
				</div>
			}
		>
			{panel}
		</GiftShell>
	);
};
