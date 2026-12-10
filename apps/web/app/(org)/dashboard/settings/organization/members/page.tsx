"use client";

import { useDashboardContext } from "@/app/(org)/dashboard/Contexts";
import { MembersCard } from "../components/MembersCard";
import { SeatRequestsCard } from "../components/SeatRequestsCard";
import { WorkspaceDiscoveryCard } from "../components/WorkspaceDiscoveryCard";

export default function MembersPage() {
	const { setInviteDialogOpen } = useDashboardContext();
	return (
		<>
			<SeatRequestsCard />
			<MembersCard setIsInviteDialogOpen={setInviteDialogOpen} />
			<WorkspaceDiscoveryCard />
		</>
	);
}
