"use client";

import { Button } from "@cap/ui";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { format } from "date-fns";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { toast } from "sonner";
import {
	type ApproveSeatRequestResult,
	approveSeatRequest,
	declineSeatRequest,
	getSeatRequests,
} from "@/actions/organization/seat-requests";
import { previewSeatChange } from "@/actions/organization/update-seat-quantity";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { SeatChangeNotice } from "@/components/SeatChangeNotice";
import {
	canManageOrganizationProSeats,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { formatAmount } from "@/utils/currency";
import {
	SettingsCard,
	SettingsRow,
	SettingsSection,
} from "../_components/settings-ui";

type Request = { id: string; name: string | null; email: string };

export function SeatRequestsCard() {
	const router = useRouter();
	const queryClient = useQueryClient();
	const { activeOrganization, user } = useDashboardContext();
	const organizationId = activeOrganization?.organization.id;
	const role = getEffectiveOrganizationRole({
		userId: user.id,
		ownerId: activeOrganization?.organization.ownerId,
		memberRole: activeOrganization?.members.find(
			(member) => member.userId === user.id,
		)?.role,
	});
	const canManage = !!role && canManageOrganizationProSeats(role);
	const queryKey = ["seat-requests", organizationId];
	const [confirming, setConfirming] = useState<string | null>(null);

	const { data } = useQuery({
		queryKey,
		queryFn: () => (organizationId ? getSeatRequests(organizationId) : null),
		enabled: Boolean(organizationId) && canManage,
		retry: false,
		staleTime: 30 * 1000,
	});

	const nextQuantity =
		data?.available && data.canAddSeats && data.spareSeats === 0
			? data.seatQuantity + 1
			: null;
	const preview = useQuery({
		queryKey: ["seat-preview", organizationId, nextQuantity],
		queryFn: () =>
			organizationId && nextQuantity
				? previewSeatChange(organizationId, nextQuantity)
				: null,
		enabled: Boolean(confirming && organizationId && nextQuantity),
		retry: false,
		staleTime: 30 * 1000,
	});

	const refresh = () => {
		queryClient.invalidateQueries({ queryKey });
	};

	const approve = useMutation({
		mutationFn: (input: { request: Request; seatQuantity?: number }) =>
			approveSeatRequest({
				requestId: input.request.id,
				seatQuantity: input.seatQuantity,
			}),
		onSuccess: (result: ApproveSeatRequestResult, { request }) => {
			refresh();
			if (!result.ok && result.reason === "billing" && result.paymentUrl) {
				queryClient.invalidateQueries({
					queryKey: ["seat-preview", organizationId],
				});
				return;
			}
			setConfirming(null);
			if (result.ok) {
				if (result.status === "approved") {
					toast.success(`${request.name || request.email} is on Cap Pro now`);
					queryClient.invalidateQueries({
						queryKey: ["subscription-details", organizationId],
					});
					router.refresh();
				} else if (result.status === "cancelled") {
					toast.message("They're no longer in this workspace.");
				}
				return;
			}
			if (result.reason === "needs_seat") {
				toast.message("There are no spare seats left. Add one to approve.");
			} else if (result.reason === "quantity_changed") {
				toast.message(
					"Your seat count just changed. Check the new price and approve again.",
				);
				queryClient.invalidateQueries({ queryKey: ["seat-preview"] });
			} else if (result.reason === "billing") {
				toast.error(result.message ?? "The seat couldn't be added.");
			} else {
				toast.error("This request isn't available anymore.");
			}
		},
		onError: () => toast.error("The request couldn't be approved. Try again."),
	});

	const decline = useMutation({
		mutationFn: (requestId: string) => declineSeatRequest(requestId),
		onSuccess: refresh,
		onError: () => toast.error("The request couldn't be updated. Try again."),
	});

	if (!data?.available || data.requests.length === 0) return null;

	const busy = approve.isPending || decline.isPending;
	const billingIssue =
		approve.data?.ok === false &&
		approve.data.paymentUrl &&
		approve.variables?.request.id === confirming
			? approve.data
			: preview.data && !preview.data.success
				? preview.data
				: null;
	const summary =
		data.spareSeats > 0
			? `You have ${data.spareSeats} spare ${data.spareSeats === 1 ? "seat" : "seats"}. Approving gives one to this person straight away.`
			: data.canAddSeats
				? "No spare seats right now. Approving adds one to your plan after you confirm the price."
				: "No spare seats right now. The workspace owner can add one.";

	return (
		<SettingsSection
			anchor="seat-requests"
			title="Seat requests"
			className="mb-8"
		>
			<SettingsCard>
				<SettingsRow
					title={`${data.requests.length} ${data.requests.length === 1 ? "person wants" : "people want"} Cap Pro`}
					description={summary}
				/>
				{data.requests.map((request) => {
					const isConfirming =
						confirming === request.id && nextQuantity !== null;
					const who = request.name || request.email;
					return (
						<SettingsRow
							key={request.id}
							title={who}
							description={`${request.name ? `${request.email}, ` : ""}asked ${format(new Date(request.requestedAt), "MMM d")}`}
							control={
								isConfirming ? null : (
									<>
										<Button
											type="button"
											size="sm"
											variant="gray"
											aria-label={`Decline ${who}`}
											disabled={busy}
											onClick={() => decline.mutate(request.id)}
										>
											Decline
										</Button>
										<Button
											type="button"
											size="sm"
											variant="dark"
											aria-label={`Approve ${who}`}
											disabled={
												busy || (data.spareSeats <= 0 && !data.canAddSeats)
											}
											onClick={() => {
												if (data.spareSeats > 0) approve.mutate({ request });
												else {
													approve.reset();
													setConfirming(request.id);
												}
											}}
										>
											Approve
										</Button>
									</>
								)
							}
						>
							{isConfirming && (
								<div className="flex flex-wrap gap-3 justify-between items-center px-4 py-3 mt-4 rounded-xl bg-gray-2">
									<span className="text-[13px] text-gray-11">
										{billingIssue ? (
											<SeatChangeNotice
												message={billingIssue.message ?? "Payment is pending."}
												paymentUrl={billingIssue.paymentUrl}
												afterPayment="After paying, refresh this page and approve the request to assign the seat."
											/>
										) : preview.isFetching ? (
											"Calculating..."
										) : preview.isError || !preview.data?.success ? (
											"Unable to calculate the price"
										) : (
											`Adds 1 seat. ${
												preview.data.proratedAmount > 0
													? `Due now: ${formatAmount(preview.data.proratedAmount / 100, preview.data.currency)}.`
													: "Nothing due now."
											} Next invoice: ${formatAmount(preview.data.recurringAmount / 100, preview.data.currency)} on ${format(new Date(preview.data.nextPaymentDate * 1000), "MMM d")}.${
												preview.data.restartsRenewal
													? " Your plan is set to end. Adding seats keeps it renewing."
													: ""
											}`
										)}
									</span>
									<div className="flex gap-2 items-center">
										<Button
											type="button"
											size="xs"
											variant="outline"
											className="px-4"
											disabled={approve.isPending}
											onClick={() => setConfirming(null)}
										>
											{billingIssue ? "Dismiss" : "Cancel"}
										</Button>
										{!billingIssue && (
											<Button
												type="button"
												size="xs"
												variant="dark"
												className="px-4"
												disabled={
													approve.isPending ||
													preview.isFetching ||
													preview.isError ||
													!preview.data?.success
												}
												spinner={approve.isPending}
												onClick={() =>
													preview.data?.success &&
													approve.mutate({
														request,
														seatQuantity: preview.data.newQuantity,
													})
												}
											>
												{approve.isPending
													? "Adding..."
													: "Add seat and approve"}
											</Button>
										)}
									</div>
								</div>
							)}
						</SettingsRow>
					);
				})}
			</SettingsCard>
		</SettingsSection>
	);
}
