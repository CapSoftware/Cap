"use client";

import { classNames } from "@cap/utils/helpers";
import NumberFlow from "@number-flow/react";
import { useCurrency } from "hooks/useCurrency";
import { ArrowUpRight, Gift } from "lucide-react";
import Link from "next/link";
import {
	Suspense,
	useCallback,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { trackEvent } from "@/app/utils/analytics";
import { useEnded } from "@/components/pages/blackfriday/Claim";
import { CODE } from "@/components/pages/blackfriday/content";
import { BTN_SECONDARY, MODE_THEME } from "@/components/pages/HomeTwo/theme";
import { homepageCopy } from "@/data/homepage-copy";
import { parsePromotionCode } from "@/lib/checkout/plans";
import { isProGiftOffer, PRO_GIFT_OFFER } from "@/lib/checkout/pro-gift";
import { Segmented, Stepper } from "./controls";
import { PLAN_LINK, PlanCard, type PlanToggle } from "./PlanCard";
import { type PricingLink, PricingParams } from "./PricingParams";
import { amountFormat, amountText, TotalWithCode } from "./TotalWithCode";
import { useGiftOfferLive } from "./useGiftOfferLive";

const copy = homepageCopy.pricing.commercial;
const theme = MODE_THEME.screenshot;

export const DesktopLicenseCard = ({ collapsed, onToggle }: PlanToggle) => {
	const { symbol } = useCurrency();
	const [licenses, setLicenses] = useState(1);
	const [yearly, setYearly] = useState(true);
	const [gift, setGift] = useState(false);
	const [loading, setLoading] = useState(false);
	const [codeApplied, setCodeApplied] = useState(false);
	const [giftCode, setGiftCode] = useState(false);
	const giftOfferLive = useGiftOfferLive();
	const offerEnded = useEnded();
	const offer = codeApplied && !offerEnded;

	const currentGift = useRef(gift);
	useLayoutEffect(() => {
		currentGift.current = gift;
	});

	const followLink = useCallback((link: PricingLink) => {
		setGift(link.gift);
		setGiftCode(isProGiftOffer(link.promo));
	}, []);

	const listPrice = yearly ? copy.pricing.yearly : copy.pricing.lifetime;
	const perLicense = offer ? listPrice / 2 : listPrice;
	const total = licenses * perLicense;

	const applyCode = (code: string) => {
		if (parsePromotionCode(code) !== CODE) {
			toast.error("Enter that code on the checkout page.");
			return false;
		}
		setCodeApplied(true);
		return true;
	};

	const checkout = async () => {
		trackEvent("pricing_cta_clicked", {
			source_page: "pricing_cards",
			plan_name: "desktop",
			cta_action: "commercial_checkout",
			target_billing_period: yearly ? "yearly" : "lifetime",
			quantity: licenses,
			gift,
			...(offer ? { promo_code: CODE } : {}),
		});
		setLoading(true);
		try {
			const response = await fetch("/api/commercial/checkout", {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({
					type: yearly ? "yearly" : "lifetime",
					quantity: licenses,
					...(gift ? { gift: true } : {}),
					...(offer ? { promo: CODE } : {}),
				}),
			});
			const data = await response.json();
			// The buyer switched between gift and purchase while this was loading.
			if (currentGift.current !== gift) return;
			if (response.ok && data.url && offer && data.discounted !== true) {
				setCodeApplied(false);
				toast.error(
					`${CODE} couldn't be applied. You can still check out at the regular price.`,
				);
				return;
			}
			if (response.ok && data.url) {
				window.location.href = data.url;
			} else {
				throw new Error(data.message);
			}
		} catch (error) {
			console.error("Error during commercial checkout:", error);
			toast.error("Failed to start checkout process");
		} finally {
			setLoading(false);
		}
	};

	return (
		<PlanCard
			name={copy.title}
			tag="Local only"
			theme={theme}
			summary={`${symbol}${amountText(offer ? copy.pricing.yearly / 2 : copy.pricing.yearly)} per license, per year`}
			collapsed={collapsed}
			onToggle={onToggle}
			blurb="A commercial license for the Cap desktop app. Unlimited local recording and editing, no cloud subscription required."
			price={
				<>
					{symbol}
					<NumberFlow value={perLicense} format={amountFormat(perLicense)} />
				</>
			}
			cadence={yearly ? "per license, per year" : "per license, one time"}
			note={
				offer
					? `50% off with ${CODE}, was ${symbol}${listPrice}.`
					: gift && giftCode && giftOfferLive
						? `Enter ${PRO_GIFT_OFFER.code} at checkout for ${PRO_GIFT_OFFER.percentOff}% off.`
						: yearly
							? `Or ${symbol}${copy.pricing.lifetime} once, for a license that never renews.`
							: `Or ${symbol}${copy.pricing.yearly} a year if you would rather pay as you go.`
			}
			controls={
				<>
					<Suspense fallback={null}>
						<PricingParams onChange={followLink} />
					</Suspense>
					<Segmented
						ariaLabel="Billing option for Desktop License"
						value={yearly ? "yearly" : "lifetime"}
						onChange={(value) => setYearly(value === "yearly")}
						options={[
							{ value: "yearly", label: "Annual" },
							{ value: "lifetime", label: "Lifetime" },
						]}
						theme={theme}
					/>
					<Stepper
						label="Licenses"
						value={licenses}
						onIncrement={() => setLicenses((prev) => prev + 1)}
						onDecrement={() => setLicenses((prev) => Math.max(1, prev - 1))}
						decrementLabel="Decrease license count"
						incrementLabel="Increase license count"
					/>
					<TotalWithCode
						theme={theme}
						code={CODE}
						percentOff={50}
						applied={offer}
						available={!offerEnded}
						onSubmit={applyCode}
						onRemove={() => setCodeApplied(false)}
					>
						<span className="font-medium tabular-nums text-[#111111]">
							{symbol}
							<NumberFlow value={total} format={amountFormat(total)} />
						</span>{" "}
						{yearly ? "per year" : "one time"}
					</TotalWithCode>
				</>
			}
			cta={
				<div className="flex gap-2">
					<button
						type="button"
						onClick={checkout}
						disabled={loading}
						className={classNames(
							BTN_SECONDARY,
							"min-w-0 flex-1 px-4 disabled:cursor-not-allowed disabled:opacity-60",
						)}
					>
						{loading
							? "Opening checkout..."
							: gift
								? "Gift Desktop License"
								: copy.cta}
					</button>
					<button
						type="button"
						onClick={() => setGift((on) => !on)}
						aria-pressed={gift}
						aria-label="Send as a gift"
						title="Send as a gift"
						className="grid size-[48px] shrink-0 place-items-center rounded-[10px] border border-[#D3DCE6] bg-white text-[#111111] transition-colors duration-200 hover:bg-[#EDF1F6] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#111111] focus-visible:ring-offset-2 focus-visible:ring-offset-white"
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
					: "One user per license. Works fully offline."
			}
			featuresTitle="What's included"
			features={copy.features}
			footer={
				<Link href="/docs/commercial-license" className={PLAN_LINK}>
					About the commercial license
					<ArrowUpRight className="size-3.5" />
				</Link>
			}
		/>
	);
};
