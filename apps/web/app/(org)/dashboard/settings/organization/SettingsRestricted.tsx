"use client";

import { useDashboardContext } from "../../Contexts";
import { SettingsCard, SettingsRow } from "./_components/settings-ui";
import { organizationOwnerName } from "./organization-owner";

export function SettingsRestricted() {
	const { activeOrganization } = useDashboardContext();
	const owner = organizationOwnerName(activeOrganization);

	return (
		<SettingsCard>
			<SettingsRow
				title={
					owner
						? `${owner} manages this organization`
						: "An owner or admin manages this organization"
				}
				description="Ask them or another admin to change organization settings."
			/>
		</SettingsCard>
	);
}
