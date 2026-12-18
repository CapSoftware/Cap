"use client";

import { buildEnv } from "@cap/env";
import { Button, Switch } from "@cap/ui";
import type { Organisation } from "@cap/web-domain";
import NumberFlow from "@number-flow/react";
import { useMutation } from "@tanstack/react-query";
import clsx from "clsx";
import { Effect } from "effect";
import { AnimatePresence, motion } from "framer-motion";
import { useCurrency } from "hooks/useCurrency";
import { Minus, Plus } from "lucide-react";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { memo, useEffect, useId, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { useStripeContext } from "@/app/Layout/StripeContext";
import { Icon } from "@/components/app-ui/icon";
import { PRICING } from "@/data/pricing";
import { CHECKOUT_RATE_LIMITED_MESSAGE } from "@/lib/checkout/messages";
import { useEffectQuery } from "@/lib/EffectRuntime";
import { Fit, Layout, useRive } from "@/lib/rive";
import { useDashboardContext } from "../../Contexts";
import type { AnalyticsRange, OrgAnalyticsResponse } from "../types";
import { DoodleFilters } from "./Doodles";
import { granularityOf } from "./format";
import Header from "./Header";
import OtherStats from "./OtherStats";
import StatsChart from "./StatsChart";

const RANGE_OPTIONS: { value: AnalyticsRange; label: string }[] = [
	{ value: "24h", label: "24 hours" },
	{ value: "7d", label: "7 days" },
	{ value: "30d", label: "30 days" },
	{ value: "lifetime", label: "All time" },
];

const RANGE_PHRASES: Record<AnalyticsRange, string> = {
	"24h": "last 24 hours",
	"7d": "last 7 days",
	"30d": "last 30 days",
	lifetime: "all time",
};

const isRange = (value: string | null): value is AnalyticsRange =>
	RANGE_OPTIONS.some((option) => option.value === value);

const DAY_MS = 24 * 60 * 60 * 1000;
const SAMPLE_VIEWS = [120, 180, 150, 240, 210, 300, 260, 340];

// Shown under the upgrade card so free plans never load real numbers.
const sampleAnalytics = (now: number): OrgAnalyticsResponse => {
	const today = new Date(now);
	const start =
		Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate()) -
		(SAMPLE_VIEWS.length - 1) * DAY_MS;
	const chart = SAMPLE_VIEWS.map((views, i) => ({
		bucket: new Date(start + i * DAY_MS).toISOString(),
		caps: i % 3 === 0 ? 2 : 1,
		views,
		comments: Math.round(views / 40),
		reactions: Math.round(views / 20),
	}));
	const sum = (key: "caps" | "views" | "comments" | "reactions") =>
		chart.reduce((total, bucket) => total + bucket[key], 0);
	const views = sum("views");
	const rows = (entries: Array<[string, number, string?]>) =>
		entries.map(([name, share, subtitle]) => ({
			name,
			subtitle: subtitle ?? null,
			views: Math.round(views * share),
			percentage: share,
		}));
	return {
		counts: {
			caps: sum("caps"),
			views,
			comments: sum("comments"),
			reactions: sum("reactions"),
		},
		chart,
		breakdowns: {
			countries: rows([
				["US", 0.4],
				["GB", 0.2],
				["DE", 0.15],
				["CA", 0.1],
			]),
			cities: rows([
				["New York", 0.2, "US"],
				["London", 0.15, "GB"],
				["Berlin", 0.1, "DE"],
				["Toronto", 0.05, "CA"],
			]),
			browsers: rows([
				["Chrome", 0.6],
				["Safari", 0.25],
				["Firefox", 0.1],
			]),
			operatingSystems: rows([
				["macOS", 0.5],
				["Windows", 0.3],
				["iOS", 0.15],
			]),
			devices: rows([
				["desktop", 0.75],
				["mobile", 0.2],
				["tablet", 0.05],
			]),
			topCaps: rows([
				["Product demo", 0.3],
				["Weekly update", 0.2],
				["Onboarding walkthrough", 0.15],
				["Bug report", 0.1],
			]).map((row) => ({ ...row, id: "" })),
		},
	};
};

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

export function AnalyticsDashboard() {
	const searchParams = useSearchParams();
	const capId = searchParams.get("capId");
	const user = useCurrentUser();
	const stripeCtx = useStripeContext();
	const { currency } = useCurrency();
	const { push, replace } = useRouter();
	const pathname = usePathname();
	const { activeOrganization, organizationData, spacesData } =
		useDashboardContext();
	const rangeParam = searchParams.get("range");
	const range: AnalyticsRange = isRange(rangeParam) ? rangeParam : "7d";
	const setRange = (next: AnalyticsRange) => {
		const params = new URLSearchParams(searchParams.toString());
		if (next === "7d") params.delete("range");
		else params.set("range", next);
		const query = params.toString();
		replace(query ? `${pathname}?${query}` : pathname, { scroll: false });
	};
	const [selectedOrgId, setSelectedOrgId] =
		useState<Organisation.OrganisationId | null>(null);
	const [selectedSpaceId, setSelectedSpaceId] = useState<string | null>(null);
	const [isAnnual, setIsAnnual] = useState(true);
	const [proQuantity, setProQuantity] = useState(1);

	const showOverlay = buildEnv.NEXT_PUBLIC_IS_CAP === "true" && !user?.isPro;
	const upgradeTitleId = useId();
	const upgradeDescriptionId = useId();
	const annualBillingId = useId();
	const upgradeButtonRef = useRef<HTMLButtonElement>(null);
	const sample = useMemo(
		() => (showOverlay ? sampleAnalytics(Date.now()) : null),
		[showOverlay],
	);

	useEffect(() => {
		if (showOverlay) upgradeButtonRef.current?.focus({ preventScroll: true });
	}, [showOverlay]);

	const pricePerUser = isAnnual
		? PRICING.pro.annualPerMonth
		: PRICING.pro.monthly;
	const totalPrice = pricePerUser * proQuantity;
	const priceFormat = {
		style: "currency",
		currency: currency.toUpperCase(),
	} as const;
	const billingText = isAnnual ? "billed annually" : "billed monthly";

	const proCheckoutMutation = useMutation({
		mutationFn: async () => {
			const planId = stripeCtx.plans[isAnnual ? "yearly" : "monthly"];

			const response = await fetch(`/api/settings/billing/subscribe`, {
				method: "POST",
				headers: {
					"Content-Type": "application/json",
				},
				body: JSON.stringify({
					priceId: planId,
					quantity: proQuantity,
					isOnBoarding: false,
				}),
			});
			const data = await response.json();

			if (data.auth === false) {
				localStorage.setItem("pendingPriceId", planId);
				localStorage.setItem("pendingQuantity", proQuantity.toString());
				push(`/login?next=/dashboard/analytics`);
				return;
			}

			if (data.subscription === true) {
				toast.success("You are already on the Cap Pro plan");
				return;
			}

			if (response.status === 429) {
				toast.error(CHECKOUT_RATE_LIMITED_MESSAGE);
				return;
			}

			if (data.url) {
				window.location.href = data.url;
			}
		},
	});

	useEffect(() => {
		if (activeOrganization?.organization.id && !selectedOrgId) {
			setSelectedOrgId(activeOrganization.organization.id);
		}
	}, [activeOrganization, selectedOrgId]);

	const orgId = selectedOrgId || activeOrganization?.organization.id;

	const query = useEffectQuery({
		queryKey: ["dashboard-analytics", orgId, selectedSpaceId, range, capId],
		queryFn: () =>
			Effect.gen(function* () {
				if (!orgId) return null;
				const url = new URL("/api/dashboard/analytics", window.location.origin);
				url.searchParams.set("orgId", orgId);
				url.searchParams.set("range", range);
				if (selectedSpaceId) {
					url.searchParams.set("spaceId", selectedSpaceId);
				}
				if (capId) {
					url.searchParams.set("capId", capId);
				}
				const response = yield* Effect.tryPromise({
					try: () => fetch(url.toString(), { cache: "no-store" }),
					catch: (cause: unknown) => cause as Error,
				});
				if (!response.ok) {
					return yield* Effect.fail(new Error("Failed to load analytics"));
				}
				return yield* Effect.tryPromise({
					try: () => response.json() as Promise<{ data: OrgAnalyticsResponse }>,
					catch: (cause: unknown) => cause as Error,
				});
			}),
		enabled: Boolean(orgId) && !showOverlay,
		staleTime: 60 * 1000,
		retry: 1,
		placeholderData: (previous, previousQuery) => {
			const key = previousQuery?.queryKey;
			return key &&
				key[1] === orgId &&
				key[2] === selectedSpaceId &&
				key[4] === capId
				? previous
				: undefined;
		},
	});

	const analytics =
		sample ?? (query.data as { data: OrgAnalyticsResponse } | undefined)?.data;
	const isError = query.isError && !analytics;
	const isRefreshError = query.isError && !!analytics && !sample;
	const isSwitching = query.isPlaceholderData;

	if (!orgId) {
		return (
			<div className="p-6 rounded-xl border border-app-line bg-app-surface text-body text-fg-2">
				Select or join an organization to view analytics.
			</div>
		);
	}

	const otherStats = analytics
		? {
				countries: analytics.breakdowns.countries,
				cities: analytics.breakdowns.cities,
				browsers: analytics.breakdowns.browsers,
				operatingSystems: analytics.breakdowns.operatingSystems,
				deviceTypes: analytics.breakdowns.devices,
				topCaps: capId ? null : analytics.breakdowns.topCaps,
			}
		: {
				countries: [],
				cities: [],
				browsers: [],
				operatingSystems: [],
				deviceTypes: [],
				topCaps: [],
			};

	return (
		<div
			className={clsx(
				"relative min-h-screen",
				showOverlay ? "overflow-hidden max-h-screen" : "pb-24",
			)}
		>
			<DoodleFilters />
			<div
				inert={showOverlay || undefined}
				className="flex flex-col gap-5 mx-auto w-full max-w-[1280px]"
			>
				<Header
					options={RANGE_OPTIONS}
					value={range}
					onChange={setRange}
					isLoading={query.isLoading}
					isFetching={query.isFetching}
					onRefresh={() => query.refetch()}
					organizations={organizationData}
					activeOrganization={activeOrganization}
					spacesData={spacesData}
					selectedOrganizationId={selectedOrgId}
					selectedSpaceId={selectedSpaceId}
					onOrganizationChange={setSelectedOrgId}
					onSpaceChange={setSelectedSpaceId}
					hideCapsSelect={!!capId}
					capId={capId}
					capName={analytics?.capName ?? null}
				/>
				{isRefreshError && (
					<p className="-mt-2 text-caption text-fg-2">
						Couldn't refresh. Showing earlier numbers.
					</p>
				)}
				<output className="sr-only">{isSwitching ? "Loading" : ""}</output>
				{isError ? (
					<section
						role="alert"
						className="flex flex-col gap-3 items-center px-6 py-16 text-center rounded-xl border border-app-line bg-app-surface"
					>
						<p className="text-title-sm text-fg-1">Analytics didn't load</p>
						<p className="text-body text-fg-2">
							Check your connection and try again.
						</p>
						<Button
							variant="gray"
							size="sm"
							type="button"
							onClick={() => query.refetch()}
							spinner={query.isFetching}
							spinnerColor="currentColor"
							spinnerBorderColor="rgba(128,128,128,0.25)"
							disabled={query.isFetching}
						>
							Try again
						</Button>
					</section>
				) : (
					<div
						aria-busy={isSwitching}
						className={clsx(
							"flex flex-col gap-5 transition-opacity duration-150 ease-snap",
							isSwitching && "opacity-50 pointer-events-none",
						)}
					>
						<StatsChart
							counts={{
								caps: analytics?.counts.caps ?? 0,
								views: analytics?.counts.views ?? 0,
								comments: analytics?.counts.comments ?? 0,
								reactions: analytics?.counts.reactions ?? 0,
							}}
							data={analytics?.chart ?? []}
							isLoading={query.isLoading}
							capId={capId}
							granularity={granularityOf(analytics?.chart ?? [])}
							animationKey={`${orgId}-${selectedSpaceId ?? ""}-${capId ?? ""}`}
							rangeLabel={RANGE_PHRASES[range]}
							onShowAllTime={
								range !== "lifetime" ? () => setRange("lifetime") : undefined
							}
						/>
						<OtherStats data={otherStats} isLoading={query.isLoading} />
					</div>
				)}
			</div>

			<AnimatePresence>
				{showOverlay && (
					<motion.div
						initial={{ opacity: 0 }}
						animate={{ opacity: 1 }}
						exit={{ opacity: 0 }}
						transition={{ duration: 0.2 }}
						className="flex overflow-hidden absolute inset-0 z-50 justify-center items-center p-4 max-h-screen backdrop-blur-[6px]"
					>
						<motion.div
							role="dialog"
							aria-modal="true"
							aria-labelledby={upgradeTitleId}
							aria-describedby={upgradeDescriptionId}
							initial={{ scale: 0.97, y: -8 }}
							animate={{ scale: 1, y: -16 }}
							exit={{ scale: 0.97, y: -8 }}
							transition={{ duration: 0.2, ease: [0.23, 1, 0.32, 1] }}
							className="flex overflow-y-auto relative flex-col mx-auto w-full max-w-[560px] max-h-full rounded-2xl border border-app-line bg-app-raised shadow-app-pop"
						>
							<div className="overflow-hidden w-full border-b h-[150px] shrink-0 border-app-line">
								<ProRiveArt />
							</div>
							<div className="flex flex-col items-center px-6 pt-6 pb-7 w-full text-center">
								<h2 id={upgradeTitleId} className="text-title-lg text-fg-1">
									Upgrade to unlock Cap Analytics
								</h2>
								<p
									id={upgradeDescriptionId}
									className="mt-1 text-body text-fg-2"
								>
									The charts show sample data. You can cancel anytime.
								</p>

								<div className="flex flex-col gap-1 items-center mt-5 sm:flex-row sm:items-baseline sm:gap-2">
									<NumberFlow
										aria-hidden
										value={totalPrice}
										className="text-3xl font-medium tabular-nums text-fg-1"
										format={priceFormat}
									/>
									<span className="sr-only">
										{new Intl.NumberFormat(undefined, priceFormat).format(
											totalPrice,
										)}
									</span>
									<span className="text-body text-fg-2">
										{proQuantity === 1 ? (
											`per seat, ${billingText}`
										) : (
											<>
												for{" "}
												<NumberFlow
													aria-hidden
													value={proQuantity}
													className="tabular-nums text-fg-1"
												/>
												<span className="sr-only">{proQuantity}</span> seats,{" "}
												{billingText}
											</>
										)}
									</span>
								</div>

								<div className="flex flex-col gap-4 justify-center items-center mt-6 w-full sm:flex-row sm:gap-10">
									<div className="flex gap-3 items-center">
										<label
											htmlFor={annualBillingId}
											className="text-ui text-fg-1"
										>
											Annual billing
										</label>
										<Switch
											id={annualBillingId}
											checked={isAnnual}
											onCheckedChange={setIsAnnual}
										/>
									</div>

									<div className="flex gap-3 items-center">
										<span className="text-ui text-fg-1">Seats</span>
										<div className="flex gap-1 items-center">
											<button
												type="button"
												aria-label="Remove a seat"
												onClick={() =>
													setProQuantity((quantity) =>
														Math.max(1, quantity - 1),
													)
												}
												className="flex justify-center items-center rounded-md transition-colors duration-150 size-8 max-sm:size-10 text-fg-1 bg-app-sunken hover:bg-app-hover focus-ring disabled:opacity-50 disabled:cursor-not-allowed"
												disabled={proQuantity <= 1}
											>
												<Icon icon={Minus} size={14} />
											</button>
											<span aria-hidden className="w-8 text-center">
												<NumberFlow
													value={proQuantity}
													className="tabular-nums text-ui text-fg-1"
												/>
											</span>
											<span className="sr-only" aria-live="polite">
												{proQuantity === 1 ? "1 seat" : `${proQuantity} seats`}
											</span>
											<button
												type="button"
												aria-label="Add a seat"
												onClick={() =>
													setProQuantity((quantity) => quantity + 1)
												}
												className="flex justify-center items-center rounded-md transition-colors duration-150 size-8 max-sm:size-10 text-fg-1 bg-app-sunken hover:bg-app-hover focus-ring"
											>
												<Icon icon={Plus} size={14} />
											</button>
										</div>
									</div>
								</div>

								<Button
									ref={upgradeButtonRef}
									variant="blue"
									size="lg"
									type="button"
									onClick={(e) => {
										e.preventDefault();
										proCheckoutMutation.mutate();
									}}
									className="mt-7 w-full max-w-sm"
									spinner={proCheckoutMutation.isPending}
									spinnerColor="currentColor"
									spinnerBorderColor="rgba(128,128,128,0.25)"
									disabled={proCheckoutMutation.isPending}
								>
									{proCheckoutMutation.isPending
										? "Opening checkout"
										: "Upgrade to Cap Pro"}
								</Button>
							</div>
						</motion.div>
					</motion.div>
				)}
			</AnimatePresence>
		</div>
	);
}
