"use client";

import { buildEnv } from "@cap/env";
import { Button, Dialog, DialogContent, Switch } from "@cap/ui";
import NumberFlow from "@number-flow/react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useCurrency } from "hooks/useCurrency";
import {
	BarChart3,
	Captions,
	Check,
	Clock,
	Cloud,
	Database,
	Globe,
	Headphones,
	Infinity as InfinityIcon,
	Link2,
	Lock,
	Mic,
	Minus,
	Plus,
	Shield,
	ShieldCheck,
	Video,
} from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import { useRouter } from "next/navigation";
import { memo, type RefObject, useContext, useRef, useState } from "react";
import { toast } from "sonner";
import {
	getSeatRequestOffer,
	requestProSeat,
} from "@/actions/organization/seat-requests";
import { DashboardContext } from "@/app/(org)/dashboard/DashboardContext";
import { useStripeContext } from "@/app/Layout/StripeContext";
import { AppButton } from "@/components/app-ui/button";
import { PRICING } from "@/data/pricing";
import { CHECKOUT_RATE_LIMITED_MESSAGE } from "@/lib/checkout/messages";
import type { CheckoutSource } from "@/lib/checkout/plans";
import { Fit, Layout, useRive } from "@/lib/rive";

export interface UpgradeModalProps {
	open: boolean;
	onboarding?: boolean;
	onOpenChange: (open: boolean) => void;
	onCheckout?: () => Promise<void>;
	dismissible?: boolean;
	reason?: "upload";
	organizationId?: string;
	source?: CheckoutSource;
	checkoutInNewTab?: boolean;
}

const modalVariants = {
	hidden: {
		opacity: 0,
		scale: 0.95,
		y: 10,
	},
	visible: {
		opacity: 1,
		scale: 1,
		y: 0,
		transition: {
			type: "spring" as const,
			duration: 0.4,
			damping: 25,
			stiffness: 500,
		},
	},
	exit: {
		opacity: 0,
		scale: 0.95,
		y: 10,
		transition: {
			duration: 0.2,
		},
	},
};

const ANNUAL_SAVINGS_PERCENT = Math.round(
	(1 - PRICING.pro.annualPerMonth / PRICING.pro.monthly) * 100,
);

const iconStyling = "text-app-accent-text size-4";

const PRO_FEATURES = [
	{
		icon: <Link2 className={iconStyling} />,
		title: "Unlimited shareable links",
		description: "No monthly limit, every video is instantly shareable",
	},
	{
		icon: <Clock className={iconStyling} />,
		title: "Unlimited recording length",
		description: "The 5 minute free recording cap is removed",
	},
	{
		icon: <Cloud className={iconStyling} />,
		title: "Unlimited cloud storage",
		description: "Keep every recording, forever",
	},
	{
		icon: <Captions className={iconStyling} />,
		title: "Cap AI",
		description: "Automatic titles, summaries, chapters & more",
	},
	{
		icon: <Globe className={iconStyling} />,
		title: "Custom domain",
		description: "Share videos from your own domain",
	},
	{
		icon: <Lock className={iconStyling} />,
		title: "Password protected videos",
		description: "Control exactly who can watch",
	},
	{
		icon: <BarChart3 className={iconStyling} />,
		title: "Analytics",
		description: "Views, engagement and viewer insights",
	},
	{
		icon: <Video className={iconStyling} />,
		title: "Upload & import videos",
		description: "Upload existing files or import straight from Loom",
	},
	{
		icon: <Mic className={iconStyling} />,
		title: "Audio & video comments",
		description: "Viewers reply on the timeline with voice or camera",
	},
	{
		icon: <Database className={iconStyling} />,
		title: "Custom storage",
		description: "Connect your own Google Drive or S3 bucket",
	},
	{
		icon: <InfinityIcon className={iconStyling} />,
		title: "Unlimited views",
		description: "No limits on video views",
	},
	{
		icon: <Shield className={iconStyling} />,
		title: "Commercial license",
		description: "Desktop app commercial license included",
	},
	{
		icon: <ShieldCheck className={iconStyling} />,
		title: "SOC 2, ISO 27001 & HIPAA",
		description: "Independently audited security & compliance",
	},
	{
		icon: <Headphones className={iconStyling} />,
		title: "Priority support",
		description: "Get help when you need it",
	},
];

const UPLOAD_FEATURE_TITLE = "Upload & import videos";
const UPLOAD_FIRST_FEATURES = [
	...PRO_FEATURES.filter((feature) => feature.title === UPLOAD_FEATURE_TITLE),
	...PRO_FEATURES.filter((feature) => feature.title !== UPLOAD_FEATURE_TITLE),
];

const UpgradeModalImpl = ({
	open,
	onOpenChange,
	onCheckout,
	onboarding,
	dismissible = true,
	reason,
	organizationId,
	source,
	checkoutInNewTab = false,
}: UpgradeModalProps) => {
	const stripeCtx = useStripeContext();
	const { currency } = useCurrency();
	const [isAnnual, setIsAnnual] = useState(false);
	const [proQuantity, setProQuantity] = useState(1);
	const upgradeButtonRef = useRef<HTMLButtonElement>(null);
	const seatButtonRef = useRef<HTMLButtonElement>(null);
	const { push, refresh } = useRouter();

	const dashboardOffer = useContext(DashboardContext).seatRequestOffer;
	const fetchedOffer = useQuery({
		queryKey: ["seat-request-offer", organizationId ?? null],
		queryFn: () => getSeatRequestOffer(organizationId),
		enabled: open && dashboardOffer === undefined,
		staleTime: 60 * 1000,
		retry: false,
	});
	const offer =
		dashboardOffer !== undefined ? dashboardOffer : (fetchedOffer.data ?? null);
	const [upgradeOnOwn, setUpgradeOnOwn] = useState(false);
	const [requestedOrganizationId, setRequestedOrganizationId] = useState<
		string | null
	>(null);
	const seatOffer = offer && !upgradeOnOwn ? offer : null;
	const seatRequested =
		Boolean(offer?.requested) ||
		(!!offer && requestedOrganizationId === offer.organizationId);

	const seatRequestMutation = useMutation({
		mutationFn: async () => {
			if (!offer) throw new Error("No workspace");
			return {
				organizationId: offer.organizationId,
				result: await requestProSeat(offer.organizationId),
			};
		},
		onSuccess: ({ organizationId: requestedId, result }) => {
			if (result.ok) {
				setRequestedOrganizationId(requestedId);
				if (dashboardOffer !== undefined) refresh();
				else void fetchedOffer.refetch();
				return;
			}
			if (result.reason === "rate_limited")
				toast.error("You've asked a few times already. Try again later.");
			else if (result.reason === "already_pro")
				toast.success("You're already on Cap Pro");
			else toast.error("Seat requests aren't available for this workspace.");
		},
		onError: () => toast.error("Your request couldn't be sent. Try again."),
	});

	const pricePerUser = isAnnual ? PRICING.pro.yearlyTotal : PRICING.pro.monthly;
	const totalPrice = pricePerUser * proQuantity;
	const billingText = isAnnual ? "billed annually" : "billed monthly";

	const proCheckoutMutation = useMutation({
		mutationFn: async (checkoutTab: Window | null) => {
			let navigated = false;
			const navigate = (url: string) => {
				navigated = true;
				if (checkoutTab)
					checkoutTab.location.href = new URL(url, window.location.href).href;
				else window.location.href = url;
			};
			try {
				const planId = stripeCtx.plans[isAnnual ? "yearly" : "monthly"];

				const response = await fetch(`/api/settings/billing/subscribe`, {
					method: "POST",
					headers: {
						"Content-Type": "application/json",
					},
					body: JSON.stringify({
						priceId: planId,
						quantity: proQuantity,
						isOnBoarding: onboarding,
						...(source ? { source } : {}),
					}),
				});
				const data = await response.json();

				if (data.auth === false) {
					localStorage.setItem("pendingPriceId", planId);
					localStorage.setItem("pendingQuantity", proQuantity.toString());
					if (checkoutTab) navigate("/login?next=/dashboard");
					else push(`/login?next=/dashboard`);
					return;
				}

				if (data.subscription === true) {
					toast.success("You are already on the Cap Pro plan");
					onOpenChange(false);
				}

				if (response.status === 429) {
					toast.error(CHECKOUT_RATE_LIMITED_MESSAGE);
					return;
				}

				await onCheckout?.();

				if (data.url) {
					navigate(data.url);
				}
			} finally {
				if (!navigated) checkoutTab?.close();
			}
		},
	});

	// The recorder keeps its recording and upload in this tab, so checkout
	// opens in a new one. The tab is opened inside the click so the browser
	// treats it as user initiated, then pointed at checkout once it is ready.
	const startCheckout = () => {
		if (proCheckoutMutation.isPending) return;
		let checkoutTab: Window | null = null;
		if (checkoutInNewTab) {
			checkoutTab = window.open("", "_blank");
			if (!checkoutTab) {
				toast.error("Allow pop-ups for Cap to open checkout in a new tab.");
				return;
			}
			checkoutTab.opener = null;
		}
		proCheckoutMutation.mutate(checkoutTab);
	};

	const handleOpenChange = (nextOpen: boolean) => {
		if (nextOpen || dismissible) {
			onOpenChange(nextOpen);
		}
	};

	return (
		<Dialog open={open} onOpenChange={handleOpenChange}>
			<DialogContent
				onEscapeKeyDown={(event) => {
					if (!dismissible) event.preventDefault();
				}}
				onInteractOutside={(event) => {
					if (!dismissible) event.preventDefault();
				}}
				// Land focus on the upgrade CTA so Space/Enter proceed natively
				// (Radix would otherwise focus the close button, where Space would
				// dismiss the dialog we just advertised a Space shortcut in).
				onOpenAutoFocus={(event) => {
					event.preventDefault();
					(seatButtonRef.current ?? upgradeButtonRef.current)?.focus();
				}}
				onKeyDown={(event) => {
					if (event.code !== "Space" || seatOffer) return;
					// Focused controls keep their native Space behavior (switch
					// toggle, stepper, close); the shortcut only fires from inert
					// targets so it never double-activates.
					const target = event.target as HTMLElement | null;
					if (
						target?.closest(
							"button, a, input, textarea, select, [role='switch'], [contenteditable]",
						)
					)
						return;
					event.preventDefault();
					startCheckout();
				}}
				className={[
					"sm:max-w-[1100px] w-[calc(100%-20px)] custom-scroll bg-app-surface border border-app-line overflow-y-auto max-h-[90vh] p-0",
					// Below md the close button sits on the sky artwork, so it gets a
					// dark glass chip to stay visible.
					"max-md:[&_[data-cap-dialog-close]]:!size-8 max-md:[&_[data-cap-dialog-close]]:!rounded-full max-md:[&_[data-cap-dialog-close]]:!bg-black/30 max-md:[&_[data-cap-dialog-close]]:!text-white max-md:[&_[data-cap-dialog-close]]:backdrop-blur-sm max-md:[&_[data-cap-dialog-close]:hover]:!bg-black/45",
					dismissible ? "" : "[&>button:last-child]:hidden",
				].join(" ")}
			>
				<AnimatePresence mode="wait">
					{open && (
						<motion.div
							className="flex relative flex-col h-full md:flex-row"
							variants={modalVariants}
							initial="hidden"
							animate="visible"
							exit="exit"
						>
							<div className="flex relative flex-col flex-1 justify-between items-end self-stretch border-r-0 border-b md:border-b-0 md:border-r border-app-line">
								<div className="h-36 md:h-[275px] border-b border-app-line w-full overflow-hidden">
									<ProRiveArt />
								</div>
								{seatOffer ? (
									<SeatRequestPanel
										organizationName={seatOffer.organizationName}
										requested={seatRequested}
										pending={seatRequestMutation.isPending}
										buttonRef={seatButtonRef}
										onRequest={() => seatRequestMutation.mutate()}
										onUpgradeOnOwn={() => setUpgradeOnOwn(true)}
										onSkip={dismissible ? () => onOpenChange(false) : undefined}
									/>
								) : (
									<div className="flex relative flex-col flex-1 justify-center items-center px-4 py-6 w-full">
										<div className="flex flex-col items-center">
											<h1 className="font-medium text-center text-title-lg text-fg-1">
												{reason === "upload"
													? "Upload and import with Cap Pro"
													: "Upgrade to Cap Pro"}
											</h1>
										</div>
										<p className="mt-1 text-center text-body text-fg-2">
											You can cancel anytime.
										</p>

										<div className="flex flex-col items-center mt-5 mb-4 w-full">
											<div className="flex flex-col gap-x-2 items-center sm:flex-row sm:items-baseline">
												<NumberFlow
													value={totalPrice}
													className="font-medium tabular-nums text-title-lg text-fg-1"
													format={{
														style: "currency",
														currency: currency.toUpperCase(),
													}}
												/>
												<span className="text-body text-fg-2">
													{proQuantity === 1 ? (
														`per user, ${billingText}`
													) : (
														<>
															for{" "}
															<NumberFlow
																value={proQuantity}
																className="tabular-nums text-fg-1"
															/>{" "}
															users, {billingText}
														</>
													)}
												</span>
											</div>

											<div className="flex flex-col gap-4 justify-evenly items-center mt-6 w-full max-w-md sm:gap-8 sm:flex-row">
												<div className="flex gap-3 items-center">
													<span className="text-ui text-fg-1">
														Annual billing
													</span>
													<Switch
														checked={isAnnual}
														onCheckedChange={() => setIsAnnual(!isAnnual)}
													/>
													<span
														className={[
															"rounded-full px-2 py-0.5 text-micro font-medium transition-colors",
															isAnnual
																? "bg-app-accent-soft text-app-accent-text"
																: "bg-app-sunken text-fg-3",
														].join(" ")}
													>
														Save {ANNUAL_SAVINGS_PERCENT}%
													</span>
												</div>

												<div className="flex gap-3 items-center">
													<span className="text-ui text-fg-1">Users:</span>
													<div className="flex gap-0.5 items-center p-0.5 rounded-full border shadow-app-xs border-app-line-strong bg-app-surface">
														<button
															type="button"
															onClick={() =>
																proQuantity > 1 &&
																setProQuantity(proQuantity - 1)
															}
															className="flex justify-center items-center rounded-full transition-colors duration-150 size-7 text-fg-1 hover:bg-app-hover focus-ring disabled:opacity-40 disabled:cursor-not-allowed disabled:hover:bg-transparent"
															disabled={proQuantity <= 1}
														>
															<Minus className="size-3.5" />
														</button>
														<NumberFlow
															value={proQuantity}
															className="mx-auto w-7 font-medium tabular-nums text-center text-ui text-fg-1"
														/>
														<button
															type="button"
															onClick={() => setProQuantity(proQuantity + 1)}
															className="flex justify-center items-center rounded-full transition-colors duration-150 size-7 text-fg-1 hover:bg-app-hover focus-ring"
														>
															<Plus className="size-3.5" />
														</button>
													</div>
												</div>
											</div>
										</div>

										<AppButton
											ref={upgradeButtonRef}
											variant="primary"
											size="lg"
											type="button"
											aria-keyshortcuts="Space"
											onClick={(e) => {
												e.preventDefault();
												startCheckout();
											}}
											className="flex-col gap-1 mt-5 w-full max-w-sm h-16"
											disabled={proCheckoutMutation.isPending}
										>
											{proCheckoutMutation.isPending ? (
												"Loading..."
											) : (
												<>
													<span>Upgrade to Cap Pro</span>
													<span className="hidden gap-1 items-center font-normal sm:flex text-micro text-white/70">
														or,
														<kbd className="flex justify-center items-center px-1 h-3.5 font-sans font-medium rounded border bg-white/15 border-white/25 text-micro text-white/80">
															spacebar
														</kbd>
													</span>
												</>
											)}
										</AppButton>
										{offer && (
											<AppButton
												variant="ghost"
												size="lg"
												className="mt-2 w-full max-w-sm"
												onClick={() => setUpgradeOnOwn(false)}
											>
												Ask {offer.organizationName} for a seat instead
											</AppButton>
										)}
										{dismissible && (
											<AppButton
												variant="ghost"
												size="lg"
												className="mt-1 w-full max-w-sm"
												onClick={() => onOpenChange(false)}
											>
												Skip
											</AppButton>
										)}
									</div>
								)}
							</div>

							<div className="flex flex-1 justify-center items-center self-stretch p-5 bg-transparent sm:p-6 md:p-8 md:bg-app-sunken">
								<div className="grid grid-cols-1 gap-x-8 gap-y-4 w-full sm:grid-cols-2 md:gap-y-5">
									{(reason === "upload"
										? UPLOAD_FIRST_FEATURES
										: PRO_FEATURES
									).map((feature) => (
										<div key={feature.title} className="flex gap-3 items-start">
											<div className="flex justify-center items-center rounded-lg border shrink-0 size-8 border-app-line bg-app-surface">
												{feature.icon}
											</div>
											<div className="min-w-0">
												<h3 className="font-medium text-ui text-fg-1">
													{feature.title}
												</h3>
												<p className="mt-0.5 text-caption text-fg-2">
													{feature.description}
												</p>
											</div>
										</div>
									))}
								</div>
							</div>
						</motion.div>
					)}
				</AnimatePresence>
			</DialogContent>
		</Dialog>
	);
};

export const UpgradeModal =
	buildEnv.NEXT_PUBLIC_IS_CAP !== "true" ? () => null : UpgradeModalImpl;

function SeatRequestPanel({
	organizationName,
	requested,
	pending,
	buttonRef,
	onRequest,
	onUpgradeOnOwn,
	onSkip,
}: {
	organizationName: string;
	requested: boolean;
	pending: boolean;
	buttonRef: RefObject<HTMLButtonElement | null>;
	onRequest: () => void;
	onUpgradeOnOwn: () => void;
	onSkip?: () => void;
}) {
	return (
		<div className="flex relative flex-col flex-1 justify-center items-center px-4 py-6 w-full text-center">
			<h1 className="max-w-md font-medium break-words text-title-lg text-fg-1">
				Get Cap Pro from {organizationName}
			</h1>
			<p className="mt-2 max-w-sm text-body text-fg-2">
				{requested
					? `We let the admins of ${organizationName} know. Pro turns on as soon as one of them approves.`
					: `${organizationName} already pays for Cap Pro. Ask for a seat and you get every Pro feature once an admin approves.`}
			</p>
			{requested ? (
				<output className="flex gap-2 justify-center items-center mt-8 w-full max-w-sm h-12 font-medium rounded-lg border text-body border-app-line bg-app-sunken text-fg-1">
					<Check className="text-app-accent-text size-4" />
					Requested
				</output>
			) : (
				<Button
					ref={buttonRef}
					variant="blue"
					type="button"
					onClick={onRequest}
					disabled={pending}
					spinner={pending}
					className="mt-8 w-full max-w-sm h-12"
				>
					<span className="truncate text-body">
						Ask {organizationName} for a seat
					</span>
				</Button>
			)}
			<AppButton
				variant="ghost"
				size="lg"
				className="mt-3 w-full max-w-sm"
				onClick={onUpgradeOnOwn}
			>
				Or upgrade on your own
			</AppButton>
			{onSkip && (
				<AppButton
					variant="ghost"
					size="lg"
					className="mt-1 w-full max-w-sm"
					onClick={onSkip}
				>
					Skip
				</AppButton>
			)}
		</div>
	);
}

const ProRiveArt = memo(() => {
	const { RiveComponent: ProModal } = useRive({
		src: "/rive/main.riv",
		artboard: "cap-pro-modal",
		animations: ["animation"],
		layout: new Layout({
			fit: Fit.Cover,
		}),
		autoplay: true,
	});

	return <ProModal className="w-full h-full" />;
});
