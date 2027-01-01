"use client";

import { classNames } from "@cap/utils/helpers";
import NumberFlow from "@number-flow/react";
import { useMutation } from "@tanstack/react-query";
import { useCurrency } from "hooks/useCurrency";
import { Gift } from "lucide-react";
import {
	Suspense,
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { startProGiftCheckout } from "@/actions/billing/pro-gift";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { useStripeContext } from "@/app/Layout/StripeContext";
import { trackEvent } from "@/app/utils/analytics";
import { useEnded } from "@/components/pages/blackfriday/Claim";
import { CODE, PRICE } from "@/components/pages/blackfriday/content";
import {
	OFFER_LINK_EVENT,
	PRICING_OFFER_ANCHOR,
} from "@/components/pages/blackfriday/SiteBanner";
import { useInAppCheckout } from "@/components/pages/checkout/useInAppCheckout";
import {
	BTN_PRIMARY,
	MODE_THEME,
	type ModeTheme,
} from "@/components/pages/HomeTwo/theme";
import { homepageCopy } from "@/data/homepage-copy";
import { PRICING } from "@/data/pricing";
import { CHECKOUT_RATE_LIMITED_MESSAGE } from "@/lib/checkout/messages";
import { isYearlyOnlyPromotion } from "@/lib/checkout/plans";
import {
	isProGiftOffer,
	MAX_PRO_GIFTS,
	PRO_GIFT_OFFER,
} from "@/lib/checkout/pro-gift";
import { Segmented, Stepper } from "./controls";
import { PlanCard, type PlanToggle } from "./PlanCard";
import { type PricingLink, PricingParams } from "./PricingParams";
import { amountFormat, amountText, TotalWithCode } from "./TotalWithCode";
import { useGiftOfferLive } from "./useGiftOfferLive";

const copy = homepageCopy.pricing.pro;

const CAP_FRIDAY_THEME: ModeTheme = {
	...MODE_THEME.instant,
	image: [
		"radial-gradient(92% 95% at 6% 6%, #FFD68C 0%, rgba(255,214,140,0) 66%)",
		"radial-gradient(70% 78% at 96% 2%, #FF8078 0%, rgba(255,128,120,0) 60%)",
		"radial-gradient(82% 76% at 92% 96%, #B0369F 0%, rgba(176,54,159,0) 62%)",
		"radial-gradient(92% 88% at 24% 100%, #FF4D8D 0%, rgba(255,77,141,0) 70%)",
	].join(","),
	base: "#FF6F8E",
	chip: "#FFE8EF",
	glyph: "#C22A63",
};

const CAP_FRIDAY_FRAME_SHADOW =
	"shadow-[0_28px_56px_-36px_rgba(255,77,141,0.6)]";

const CAP_FRIDAY_CTA =
	"inline-flex h-[48px] w-full items-center justify-center rounded-[12px] bg-[#141012] px-6 text-[16px] font-medium text-[#F5F1EA] shadow-[inset_0_1px_0_rgba(255,255,255,0.16),0_1px_2px_rgba(20,16,18,0.4),0_14px_28px_-12px_rgba(255,77,141,0.65)] transition-[background-color,transform,box-shadow] duration-200 hover:bg-[#261C22] hover:shadow-[inset_0_1px_0_rgba(255,255,255,0.16),0_2px_4px_rgba(20,16,18,0.4),0_18px_34px_-12px_rgba(255,77,141,0.8)] active:translate-y-px focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#141012] focus-visible:ring-offset-2 focus-visible:ring-offset-white disabled:cursor-not-allowed disabled:opacity-60";

export const ProCard = ({ collapsed, onToggle }: PlanToggle) => {
	const stripeCtx = useStripeContext();
	const user = useCurrentUser();
	const { symbol } = useCurrency();
	const [users, setUsers] = useState(1);
	const [annual, setAnnual] = useState(false);
	const [gift, setGift] = useState(false);
	const [promo, setPromo] = useState<string | null>(null);
	const [giftCode, setGiftCode] = useState(false);
	const offerEnded = useEnded();
	const inAppCheckout = useInAppCheckout();

	const capFriday = isYearlyOnlyPromotion(promo) && !offerEnded;
	const discounted = capFriday && annual && !gift;
	const giftOfferLive = useGiftOfferLive();
	const giftDiscounted = gift && giftCode && giftOfferLive;
	const theme = capFriday ? CAP_FRIDAY_THEME : MODE_THEME.instant;

	const card = useRef({ collapsed, onToggle, gift });
	useLayoutEffect(() => {
		card.current = { collapsed, onToggle, gift };
	});
	const scrollWhenOpen = useRef(false);

	useEffect(() => {
		if (!capFriday) return;
		const showOffer = () => {
			setAnnual(true);
			if (!card.current.collapsed) return;
			scrollWhenOpen.current = true;
			card.current.onToggle();
		};
		showOffer();
		window.addEventListener(OFFER_LINK_EVENT, showOffer);
		return () => window.removeEventListener(OFFER_LINK_EVENT, showOffer);
	}, [capFriday]);

	useEffect(() => {
		if (collapsed || !scrollWhenOpen.current) return;
		scrollWhenOpen.current = false;
		document.getElementById(PRICING_OFFER_ANCHOR)?.scrollIntoView();
	}, [collapsed]);

	const giftList = annual ? PRICING.pro.yearlyTotal : copy.pricing.monthly;
	const giftPrice = giftDiscounted
		? (giftList * (100 - PRO_GIFT_OFFER.percentOff)) / 100
		: giftList;

	const perUser = gift
		? giftPrice
		: discounted
			? PRICE.perMonth
			: annual
				? copy.pricing.annual
				: copy.pricing.monthly;
	const total = gift
		? giftPrice * users
		: discounted
			? PRICE.now * users
			: annual
				? PRICING.pro.yearlyTotal * users
				: copy.pricing.monthly * users;
	const checkoutPromo = discounted ? { promo: CODE } : {};

	const guestCheckout = useMutation({
		mutationFn: async (priceId: string) => {
			const response = await fetch("/api/settings/billing/guest-checkout", {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({ priceId, quantity: users, ...checkoutPromo }),
			});
			const data = await response.json();
			if (response.status === 429) {
				toast.error(CHECKOUT_RATE_LIMITED_MESSAGE);
				return;
			}
			if (data.url) {
				window.location.href = data.url;
			} else {
				toast.error("Failed to create checkout session");
			}
		},
		onError: () => {
			toast.error("An error occurred. Please try again.");
		},
	});

	const planCheckout = useMutation({
		mutationFn: async () => {
			const priceId = stripeCtx.plans[annual ? "yearly" : "monthly"];
			trackEvent("pricing_cta_clicked", {
				source_page: "pricing_cards",
				plan_name: "pro",
				authenticated: Boolean(user?.email),
				is_pro: Boolean(user?.isPro),
				cta_action: user?.email ? "checkout" : "guest_checkout",
				target_billing_period: annual ? "annual" : "monthly",
				quantity: users,
			});

			if (inAppCheckout) {
				inAppCheckout.open({
					plan: annual ? "yearly" : "monthly",
					seats: users,
					...checkoutPromo,
				});
				return;
			}

			const response = await fetch("/api/settings/billing/subscribe", {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({ priceId, quantity: users, ...checkoutPromo }),
			});
			const data = await response.json();

			if (data.auth === false) {
				await guestCheckout.mutateAsync(priceId);
				return;
			}
			if (data.subscription === true) {
				toast.success("You are already on the Cap Pro plan");
			}
			if (response.status === 429) {
				toast.error(CHECKOUT_RATE_LIMITED_MESSAGE);
				return;
			}
			if (data.url) {
				window.location.href = data.url;
			}
		},
		onError: () => {
			toast.error("Failed to start subscription process");
		},
	});

	const giftCheckout = useMutation({
		mutationFn: async () => {
			trackEvent("pricing_cta_clicked", {
				source_page: "pricing_cards",
				plan_name: "pro",
				authenticated: Boolean(user?.email),
				is_pro: Boolean(user?.isPro),
				cta_action: "gift_checkout",
				target_billing_period: annual ? "annual" : "monthly",
				quantity: users,
				gift: true,
			});
			const result = await startProGiftCheckout({
				plan: annual ? "yearly" : "monthly",
				quantity: users,
				...(giftDiscounted ? { promo: PRO_GIFT_OFFER.code } : {}),
			});
			// The buyer left gift mode while this was loading.
			if (!card.current.gift) return;
			if (result.ok) {
				if (giftDiscounted && !result.discounted) {
					setGiftCode(false);
					toast.error(
						`${PRO_GIFT_OFFER.code} couldn't be applied. You can still check out at the regular price.`,
					);
					return;
				}
				window.location.href = result.url;
				return;
			}
			toast.error(
				result.reason === "rate_limited"
					? CHECKOUT_RATE_LIMITED_MESSAGE
					: "Failed to start the gift checkout. Please try again.",
			);
		},
		onError: () => {
			toast.error("Failed to start the gift checkout. Please try again.");
		},
	});

	const openGift = useCallback(() => {
		setAnnual(true);
		setUsers((prev) => Math.min(prev, MAX_PRO_GIFTS));
		setGift(true);
	}, []);

	const followLink = useCallback(
		(link: PricingLink) => {
			setPromo(link.promo);
			setGiftCode(isProGiftOffer(link.promo));
			if (link.gift) {
				openGift();
				return;
			}
			// Gifts open on a year. Plans someone picked for themselves stay put.
			if (!card.current.gift) return;
			setGift(false);
			setAnnual(false);
		},
		[openGift],
	);

	const applyGiftCode = (code: string) => {
		if (!isProGiftOffer(code)) {
			toast.error("That code doesn't work on gifts.");
			return false;
		}
		setGiftCode(true);
		return true;
	};

	const loading =
		giftCheckout.isPending ||
		planCheckout.isPending ||
		guestCheckout.isPending ||
		Boolean(inAppCheckout?.pending);

	return (
		<>
			<Suspense fallback={null}>
				<PricingParams onChange={followLink} />
			</Suspense>
			<PlanCard
				id={PRICING_OFFER_ANCHOR}
				name={copy.title}
				tag={capFriday ? "Cap Friday, 50% off" : "Most popular"}
				theme={theme}
				frameShadow={capFriday ? CAP_FRIDAY_FRAME_SHADOW : undefined}
				summary={
					gift
						? `${symbol}${amountText(giftPrice)} per gift, one time`
						: `${symbol}${discounted ? PRICE.perMonth : copy.pricing.monthly} per user, per month`
				}
				collapsed={collapsed}
				onToggle={onToggle}
				featured
				blurb="Everything in Desktop, plus unlimited cloud sharing, AI, and team collaboration."
				price={
					<>
						{symbol}
						<NumberFlow value={perUser} format={amountFormat(perUser)} />
					</>
				}
				cadence={
					<span className="relative">
						{gift ? "per gift, one time" : "per user, per month"}
						{discounted ? (
							<>
								<span className="sr-only">, was </span>
								<s className="absolute bottom-full left-0 mb-px text-[17px] leading-none tracking-[-0.02em] tabular-nums text-[rgba(17,17,17,0.4)]">
									{symbol}
									{copy.pricing.annual}
								</s>
							</>
						) : null}
					</span>
				}
				note={
					giftDiscounted
						? `${PRO_GIFT_OFFER.percentOff}% off with ${PRO_GIFT_OFFER.code}, was ${symbol}${giftList}.`
						: gift
							? annual
								? "A year of Cap Pro. It never renews."
								: "A month of Cap Pro. It never renews."
							: discounted
								? `Billed annually. ${CODE} applied.`
								: capFriday
									? "Cap Friday is 50% off annual billing."
									: annual
										? "Billed annually. Save 32% against monthly."
										: `Or ${symbol}${copy.pricing.annual} a month, billed annually.`
				}
				controls={
					<>
						<Segmented
							ariaLabel={gift ? "Gift length" : "Billing cycle for Cap Pro"}
							value={annual ? "annual" : "monthly"}
							onChange={(value) => {
								if ((value === "annual") === annual) return;
								setAnnual(value === "annual");
								trackEvent("pricing_billing_toggled", {
									source_page: "pricing_cards",
									plan_name: "pro",
									target_billing_period: value,
								});
							}}
							options={[
								{ value: "monthly", label: gift ? "1 month" : "Monthly" },
								{
									value: "annual",
									label: gift ? "1 year" : "Annual",
									badge: capFriday && !gift ? "50% off" : "Save 32%",
								},
							]}
							theme={theme}
						/>
						<Stepper
							label={gift ? "Gifts" : "Users"}
							value={users}
							onIncrement={() => setUsers((prev) => prev + 1)}
							onDecrement={() => setUsers((prev) => Math.max(1, prev - 1))}
							decrementLabel={
								gift ? "Decrease gift count" : "Decrease user count"
							}
							incrementLabel={
								gift ? "Increase gift count" : "Increase user count"
							}
							max={gift ? MAX_PRO_GIFTS : undefined}
						/>
						{gift ? (
							<TotalWithCode
								theme={theme}
								code={PRO_GIFT_OFFER.code}
								percentOff={PRO_GIFT_OFFER.percentOff}
								applied={giftDiscounted}
								available={giftOfferLive}
								disabled={loading}
								onSubmit={applyGiftCode}
								onRemove={() => setGiftCode(false)}
							>
								<span className="font-medium tabular-nums text-[#111111]">
									{symbol}
									<NumberFlow value={total} format={amountFormat(total)} />
								</span>{" "}
								one time
							</TotalWithCode>
						) : (
							<p className="flex items-baseline justify-between text-[14px] text-[rgba(17,17,17,0.6)]">
								<span>Total</span>
								<span>
									{discounted ? (
										<>
											<s className="mr-1.5 tabular-nums text-[rgba(17,17,17,0.38)]">
												{symbol}
												{PRICING.pro.yearlyTotal * users}
											</s>
											<span className="sr-only">now </span>
										</>
									) : null}
									<span className="font-medium tabular-nums text-[#111111]">
										{symbol}
										<NumberFlow value={total} />
									</span>{" "}
									{annual ? "per year" : "per month"}
								</span>
							</p>
						)}
					</>
				}
				cta={
					<div className="flex gap-2">
						<button
							type="button"
							onClick={() =>
								gift ? giftCheckout.mutate() : planCheckout.mutate()
							}
							onPointerEnter={inAppCheckout?.warm}
							onTouchStart={inAppCheckout?.warm}
							onFocus={inAppCheckout?.warm}
							disabled={loading}
							className={classNames(
								discounted
									? CAP_FRIDAY_CTA
									: classNames(
											BTN_PRIMARY,
											"w-full disabled:cursor-not-allowed disabled:opacity-60",
										),
								"min-w-0 flex-1",
							)}
						>
							{loading
								? "Opening checkout..."
								: gift
									? "Gift Cap Pro"
									: discounted
										? "Claim 50% off"
										: "Get Cap Pro"}
						</button>
						<button
							type="button"
							onClick={() => (gift ? setGift(false) : openGift())}
							disabled={loading}
							aria-pressed={gift}
							aria-label="Give Cap Pro as a gift"
							title="Give Cap Pro as a gift"
							className="grid size-[48px] shrink-0 place-items-center rounded-[12px] border border-[#D3DCE6] bg-white text-[#111111] transition-colors duration-200 hover:bg-[#EDF1F6] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] focus-visible:ring-offset-2 focus-visible:ring-offset-white disabled:cursor-not-allowed disabled:opacity-60"
							style={
								gift
									? {
											background: theme.chip,
											borderColor: theme.accent,
											color: theme.glyph,
										}
									: undefined
							}
						>
							<Gift className="size-[18px]" strokeWidth={1.75} />
						</button>
					</div>
				}
				ctaNote={
					gift
						? "They claim it with a link you send."
						: "Cancel anytime. Your recordings stay yours."
				}
				featuresTitle="Everything in Desktop License, plus:"
				features={copy.features.slice(1)}
			/>
		</>
	);
};
