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
import { AppButton } from "@/components/app-ui/button";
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
				description="Loading your plan…"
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

	if (!subscription && activeOrganization?.ownerIsPro) {
		return (
			<SettingsRow
				icon={icon}
				title="Cap Pro"
				description="Pro is active on your account."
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
					<AppButton
						className="[@media(pointer:coarse)]:h-10"
						variant="primary"
						onClick={() => setUpgradeModalOpen(true)}
					>
						Upgrade to Pro
					</AppButton>
				}
			/>
		);
	}

	const pastDue = subscription.status === "past_due";
	const canceling = subscription.cancelAtPeriodEnd && !pastDue;
	const pause = pastDue || canceling ? null : subscription.pause;
	const statusLabel = pastDue
		? "Payment failed"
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
	const { billingInterval, currentQuantity, currency } = subscription;
	const seatAmount =
		subscription.pricePerSeat * (billingInterval === "year" ? 12 : 1);
	const totalAmountLabel = formatAmount(seatAmount * currentQuantity, currency);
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
							: canceling || pause?.started
								? "warning"
								: "positive"
					}
				>
					{statusLabel}
				</StatusChip>
			}
			description={
				<>
					<span className="font-medium tabular-nums text-fg-1">
						{totalAmountLabel} per {billingInterval}
					</span>{" "}
					·{" "}
					{currentQuantity === 1
						? "1 seat"
						: `${currentQuantity} seats at ${formatAmount(seatAmount, currency)} each`}
					<br />
					{pastDue ? (
						<span className="text-app-danger-text">
							Your last payment failed. Update your payment method to keep Pro
							active; we'll keep retrying in the meantime. You can also cancel
							without adding a card.
						</span>
					) : canceling ? (
						<span className="text-amber-11">
							Your subscription ends on {nextBillingDate}. You keep Pro until
							then; add seats or use Manage billing to resume.
						</span>
					) : pause ? (
						<span className="text-amber-11">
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
								className="font-medium underline rounded-sm transition-colors duration-150 underline-offset-4 text-fg-1 hover:text-fg-2 focus-ring"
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
							size="sm"
							variant="blue"
							spinner={resuming}
							onClick={handleResume}
							disabled={resuming}
						>
							{pause.started ? "Resume now" : "Don't pause"}
						</Button>
					) : canCancelInApp ? (
						<AppButton
							className="[@media(pointer:coarse)]:h-10"
							variant="secondary"
							onClick={() => {
								trackEvent("cancel_flow_opened");
								setCancelOpen(true);
							}}
						>
							Cancel plan
						</AppButton>
					) : null}
					<Button
						type="button"
						size="sm"
						variant="outline"
						spinner={billingLoading}
						onClick={handleManageBilling}
						disabled={billingLoading}
					>
						{billingLoading ? "Loading…" : "Manage billing"}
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
