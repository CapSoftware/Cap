"use client";

import { Button } from "@cap/ui";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { format } from "date-fns";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useCallback, useState } from "react";
import { toast } from "sonner";
import { resumeSubscription } from "@/actions/billing/cancel-flow";
import {
	getSubscriptionDetails,
	type SubscriptionDetails,
} from "@/actions/organization/get-subscription-details";
import { manageBilling } from "@/actions/organization/manage-billing";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { trackEvent } from "@/app/utils/analytics";
import { formatAmount } from "@/utils/currency";
import { PlanDoodle } from "../_components/doodles";
import { SettingsRow, StatusChip } from "../_components/settings-ui";
import { CancelPlanDialog } from "./CancelPlanDialog";

export function BillingSummaryCard({
	cancelFlow = false,
	pauseReminders = false,
}: {
	cancelFlow?: boolean;
	pauseReminders?: boolean;
}) {
	const { activeOrganization, setUpgradeModalOpen } = useDashboardContext();
	const router = useRouter();
	const queryClient = useQueryClient();
	const [billingLoading, setBillingLoading] = useState(false);
	const [cancelOpen, setCancelOpen] = useState(false);
	const [resuming, setResuming] = useState(false);
	const organizationId = activeOrganization?.organization.id;

	const {
		data: subscription,
		isLoading,
		isError,
	} = useQuery<SubscriptionDetails | null>({
		queryKey: ["subscription-details", organizationId],
		queryFn: () => {
			if (!organizationId) return null;
			return getSubscriptionDetails(organizationId);
		},
		enabled: !!organizationId,
		staleTime: 60 * 1000,
	});

	const handleManageBilling = useCallback(async () => {
		setBillingLoading(true);
		try {
			const url = await manageBilling();
			router.push(url);
		} catch {
			toast.error("An error occurred while managing billing");
		} finally {
			setBillingLoading(false);
		}
	}, [router]);

	const refreshPlan = useCallback(() => {
		void queryClient.invalidateQueries({
			queryKey: ["subscription-details", organizationId],
		});
		router.refresh();
	}, [queryClient, organizationId, router]);

	const handleResume = useCallback(async () => {
		setResuming(true);
		const result = await resumeSubscription().catch(() => ({
			ok: false as const,
			message: "Couldn't resume your plan.",
		}));
		setResuming(false);
		if (!result.ok) {
			toast.error(result.message);
			return;
		}
		trackEvent("plan_pause_resumed");
		toast.success("Cap Pro is back on");
		refreshPlan();
	}, [refreshPlan]);

	const icon = <PlanDoodle />;

	if (isLoading) {
		return (
			<SettingsRow
				icon={icon}
				title="Cap Pro"
				description="Loading your plan..."
			/>
		);
	}

	if (isError) {
		return (
			<SettingsRow
				icon={icon}
				title="Plan"
				description="Unable to load billing details. Please try again later."
			/>
		);
	}

	if (!subscription) {
		return (
			<SettingsRow
				icon={icon}
				title="Upgrade to Cap Pro"
				description="Get unlimited sharing, custom domains, Cap AI, and more."
				control={
					<Button
						type="button"
						size="xs"
						variant="dark"
						className="px-4"
						onClick={() => setUpgradeModalOpen(true)}
					>
						Upgrade to Pro
					</Button>
				}
			/>
		);
	}

	const pastDue = subscription.status === "past_due";
	const canceling = subscription.cancelAtPeriodEnd && !pastDue;
	const pause = pastDue || canceling ? null : subscription.pause;
	const gift = subscription.gift && canceling;
	const statusLabel = pastDue
		? "Payment failed"
		: gift
			? "Gift"
			: canceling
				? "Canceling"
				: pause?.started
					? "Paused"
					: subscription.status === "trialing"
						? "Trialing"
						: "Active";
	const canCancelInApp =
		cancelFlow &&
		(pastDue ||
			(!subscription.cancelAtPeriodEnd &&
				!subscription.collectionPaused &&
				(subscription.status === "active" ||
					subscription.status === "trialing")));
	const intervalLabel =
		subscription.billingInterval === "year" ? "annually" : "monthly";
	const totalAmount = subscription.pricePerSeat * subscription.currentQuantity;
	const seatAmountLabel = formatAmount(
		subscription.pricePerSeat,
		subscription.currency,
	);
	const totalAmountLabel = formatAmount(totalAmount, subscription.currency);
	const nextBillingDate = format(
		new Date(subscription.currentPeriodEnd * 1000),
		"MMM d, yyyy",
	);

	return (
		<SettingsRow
			icon={icon}
			title={subscription.planName}
			meta={
				<StatusChip
					tone={
						pastDue
							? "danger"
							: (canceling && !gift) || pause?.started
								? "warning"
								: "positive"
					}
				>
					{statusLabel}
				</StatusChip>
			}
			description={
				<>
					{gift ? null : <>{seatAmountLabel}/seat/mo · </>}
					{subscription.currentQuantity}{" "}
					{subscription.currentQuantity === 1 ? "seat" : "seats"}
					{gift ? (
						", paid for as a gift"
					) : (
						<>
							{" "}
							· {totalAmountLabel}/mo, billed {intervalLabel}
						</>
					)}
					<br />
					{pastDue ? (
						<span className="text-red-700">
							Your last payment failed. Update your payment method to keep Pro
							active; we'll keep retrying in the meantime. You can also cancel
							without adding a card.
						</span>
					) : gift ? (
						<>
							Cap Pro is yours until {nextBillingDate}. It ends then unless you
							choose to renew in Manage billing.
						</>
					) : canceling ? (
						<span className="text-amber-700">
							Your subscription ends on {nextBillingDate}. You keep Pro until
							then; add seats or use Manage billing to resume.
						</span>
					) : pause ? (
						<span className="text-amber-700">
							{pause.started
								? "Paused"
								: `Pausing from ${format(new Date(pause.startsAt * 1000), "MMM d, yyyy")}`}
							{pause.resumesAt
								? ` until ${format(new Date(pause.resumesAt * 1000), "MMM d, yyyy")}`
								: ""}
							. Your videos stay shareable and new recordings use the free plan
							while paused.
						</span>
					) : (
						<>Next billing date: {nextBillingDate}</>
					)}
					{subscription.canSwitchToYearly ? (
						<>
							{" · "}
							<Link
								href="/checkout?plan=yearly"
								className="font-medium underline underline-offset-4 text-gray-12 hover:text-gray-11"
							>
								Switch to yearly billing and save
							</Link>
						</>
					) : null}
				</>
			}
			control={
				<>
					{pause ? (
						<Button
							type="button"
							size="xs"
							variant="dark"
							className="px-4"
							spinner={resuming}
							onClick={handleResume}
							disabled={resuming}
						>
							{pause.started ? "Resume now" : "Don't pause"}
						</Button>
					) : canCancelInApp ? (
						<Button
							type="button"
							size="xs"
							variant="gray"
							className="px-4"
							onClick={() => {
								trackEvent("cancel_flow_opened");
								setCancelOpen(true);
							}}
						>
							Cancel plan
						</Button>
					) : null}
					<Button
						type="button"
						size="xs"
						variant="outline"
						className="px-4"
						spinner={billingLoading}
						onClick={handleManageBilling}
						disabled={billingLoading}
					>
						{billingLoading ? "Loading..." : "Manage billing"}
					</Button>
					{cancelFlow ? (
						<CancelPlanDialog
							open={cancelOpen}
							onOpenChange={setCancelOpen}
							details={subscription}
							onChanged={refreshPlan}
							onManageBilling={handleManageBilling}
							pauseReminders={pauseReminders}
						/>
					) : null}
				</>
			}
		/>
	);
}
