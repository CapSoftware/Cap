import { useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { getEffectiveOrganizationRole } from "@/lib/permissions/roles";
import { useDashboardContext } from "../../../Contexts";
import { SettingsRow } from "../_components/settings-ui";
import DeleteOrgDialog from "./DeleteOrgDialog";

const DeleteOrg = () => {
	const [toggleDeleteDialog, setToggleDeleteDialog] = useState(false);
	const { activeOrganization, organizationData, user } = useDashboardContext();
	const currentMember = activeOrganization?.members.find(
		(member) => member.userId === user.id,
	);
	const currentRole = getEffectiveOrganizationRole({
		userId: user.id,
		ownerId: activeOrganization?.organization.ownerId,
		memberRole: currentMember?.role,
	});
	const canDeleteOrganization = currentRole === "owner";

	return (
		<>
			{canDeleteOrganization && (
				<DeleteOrgDialog
					open={toggleDeleteDialog}
					onOpenChange={setToggleDeleteDialog}
				/>
			)}
			<SettingsRow
				title="Delete organization"
				description={
					canDeleteOrganization
						? "Deletes the organization and all its videos, including private ones."
						: "Deleting this organization requires the owner's permission."
				}
				control={
					canDeleteOrganization ? (
						<AppButton
							variant="secondary"
							disabled={!activeOrganization || !organizationData}
							className="text-app-danger-text border-app-danger-line hover:bg-app-danger-soft [@media(pointer:coarse)]:h-10"
							onClick={(e) => {
								e.stopPropagation();
								e.preventDefault();
								setToggleDeleteDialog(true);
							}}
						>
							Delete organization
						</AppButton>
					) : null
				}
			/>
		</>
	);
};

export default DeleteOrg;
