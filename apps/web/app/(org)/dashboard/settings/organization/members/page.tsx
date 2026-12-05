"use client";

import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { MembersCard } from "../components/MembersCard";
import { WorkspaceDiscoveryCard } from "../components/WorkspaceDiscoveryCard";

export default function MembersPage() {
	const { setInviteDialogOpen } = useDashboardContext();
	return (
		<>
			<MembersCard setIsInviteDialogOpen={setInviteDialogOpen} />
			<WorkspaceDiscoveryCard />
		</>
	);
}
