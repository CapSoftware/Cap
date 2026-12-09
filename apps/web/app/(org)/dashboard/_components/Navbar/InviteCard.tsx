"use client";

import { UserPlus, X } from "lucide-react";
import { useState } from "react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import {
	canManageOrganizationMembers,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../../Contexts";
import { dismissInviteCard } from "./invite-card-actions";

const MAX_VISIBLE = 4;

export function InviteCard() {
	const {
		activeOrganization,
		sidebarCollapsed,
		setInviteDialogOpen,
		user,
		userPreferences,
	} = useDashboardContext();
	const storedDismissal = Boolean(
		userPreferences &&
			"inviteCardDismissedAt" in userPreferences &&
			userPreferences.inviteCardDismissedAt,
	);
	const [dismissed, setDismissed] = useState(storedDismissal);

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

	if (dismissed || sidebarCollapsed || !canInvite || !activeOrganization)
		return null;

	const members = activeOrganization.members;
	const memberCount = activeOrganization.memberCount ?? members.length;
	const alone = memberCount <= 1;

	return (
		<div className="relative p-3 mb-2 rounded-xl border border-app-line bg-app-surface">
			<button
				type="button"
				aria-label="Dismiss"
				onClick={() => {
					setDismissed(true);
					dismissInviteCard().catch(() => {});
				}}
				className="flex absolute top-2 right-2 justify-center items-center rounded-md transition-colors duration-150 hit size-6 text-fg-3 hover:bg-app-hover hover:text-fg-1 focus-ring"
			>
				<Icon icon={X} size={14} />
			</button>
			<p className="pr-6 font-medium truncate text-ui text-fg-1">
				{alone
					? "Bring your team"
					: `${memberCount} in ${activeOrganization.organization.name}`}
			</p>
			<p className="mt-0.5 text-caption text-fg-2">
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
					size="md"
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
