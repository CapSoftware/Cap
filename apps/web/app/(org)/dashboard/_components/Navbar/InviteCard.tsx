"use client";

import { UserPlus } from "lucide-react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import {
	canManageOrganizationMembers,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../../Contexts";

const MAX_VISIBLE = 4;

export function InviteCard() {
	const { activeOrganization, sidebarCollapsed, setInviteDialogOpen, user } =
		useDashboardContext();

	const currentMember = activeOrganization?.members.find(
		(member) => member.userId === user?.id,
	);
	const canInvite = canManageOrganizationMembers(
		getEffectiveOrganizationRole({
			userId: user?.id,
			ownerId: activeOrganization?.organization.ownerId,
			memberRole: currentMember?.role,
		}),
	);

	if (sidebarCollapsed || !canInvite || !activeOrganization) return null;

	const members = activeOrganization.members;
	const memberCount = activeOrganization.memberCount ?? members.length;
	const alone = memberCount <= 1;

	return (
		<div className="p-3 mb-2 rounded-xl border border-app-line bg-app-surface">
			<p className="font-medium text-ui text-fg-1">
				{alone
					? "Bring your team"
					: `${memberCount} in ${activeOrganization.organization.name}`}
			</p>
			<p className="mt-0.5 text-caption text-fg-3">
				{alone
					? "Teammates see everything you share to a space."
					: "Invite more people to watch and reply."}
			</p>
			<div className="flex gap-2 justify-between items-center mt-3">
				<div className="flex items-center">
					{members.slice(0, MAX_VISIBLE).map((member, index) => (
						<SignedImageUrl
							key={member.id}
							image={member.user?.image}
							name={member.user?.name ?? member.user?.email ?? "Teammate"}
							className={`size-6 rounded-full ring-2 ring-app-surface ${index > 0 ? "-ml-1.5" : ""}`}
							letterClass="text-micro"
						/>
					))}
				</div>
				<AppButton
					size="sm"
					variant="secondary"
					onClick={() => setInviteDialogOpen(true)}
				>
					<Icon icon={UserPlus} size={14} className="text-fg-3" />
					Invite
				</AppButton>
			</div>
		</div>
	);
}
