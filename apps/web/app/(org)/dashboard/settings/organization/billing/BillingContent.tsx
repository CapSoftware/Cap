"use client";

import type { ReactNode } from "react";
import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import {
	canManageOrganizationBilling,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import {
	SettingsCard,
	SettingsRow,
	SettingsSection,
} from "../_components/settings-ui";
import { BillingSummaryCard } from "../components/BillingSummaryCard";
import { SeatManagementCard } from "../components/SeatManagementCard";
import { organizationOwnerName } from "../organization-owner";

export function BillingContent({
	addOns,
	cancelFlow = false,
	pauseReminders = false,
}: {
	addOns: ReactNode;
	cancelFlow?: boolean;
	pauseReminders?: boolean;
}) {
	const { activeOrganization, user } = useDashboardContext();
	const currentMember = activeOrganization?.members.find(
		(member) => member.userId === user.id,
	);
	const currentRole = getEffectiveOrganizationRole({
		userId: user.id,
		ownerId: activeOrganization?.organization.ownerId,
		memberRole: currentMember?.role,
	});

	if (!canManageOrganizationBilling(currentRole)) {
		const owner = organizationOwnerName(activeOrganization);
		return (
			<SettingsSection title="Plan">
				<SettingsCard>
					<SettingsRow
						title={
							owner
								? `${owner} manages billing`
								: "The organization owner manages billing"
						}
						description="Ask them to change the plan, seats or payment details."
					/>
				</SettingsCard>
			</SettingsSection>
		);
	}

	return (
		<div className="flex flex-col gap-10">
			<SettingsSection title="Plan">
				<SettingsCard>
					<BillingSummaryCard
						cancelFlow={cancelFlow}
						pauseReminders={pauseReminders}
					/>
					{activeOrganization?.hasActiveProSeatProvider && (
						<SeatManagementCard key={activeOrganization.organization.id} />
					)}
				</SettingsCard>
			</SettingsSection>
			{addOns}
		</div>
	);
}
