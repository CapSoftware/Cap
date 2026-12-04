import { getCurrentUser } from "@cap/database/auth/session";
import { findTeamPathOffer, teamPathSnoozed } from "@/lib/team-path";
import { findDiscoverableWorkspaces } from "@/lib/workspace-discovery";
import { TeamPathCard } from "./TeamPathCard";
import { WorkspaceDiscoveryCard } from "./WorkspaceDiscoveryCard";

async function discoverableWorkspace(
	user: NonNullable<Awaited<ReturnType<typeof getCurrentUser>>>,
) {
	try {
		const [workspace] = await findDiscoverableWorkspaces(user);
		return workspace ?? null;
	} catch (error) {
		console.error("[workspace-discovery] Could not load workspaces", {
			error: error instanceof Error ? error.message : String(error),
		});
		return null;
	}
}

export async function TeamPathSlot() {
	const user = await getCurrentUser();
	if (!user || teamPathSnoozed(user.preferences)) return null;
	const workspace = await discoverableWorkspace(user);
	if (workspace) return <WorkspaceDiscoveryCard workspace={workspace} />;
	const offer = await findTeamPathOffer(user);
	return offer ? <TeamPathCard offer={offer} /> : null;
}
