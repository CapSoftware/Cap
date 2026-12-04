import { getCurrentUser } from "@cap/database/auth/session";
import { findTeamPathOffer } from "@/lib/team-path";
import { TeamPathCard } from "./TeamPathCard";

export async function TeamPathSlot() {
	const user = await getCurrentUser();
	if (!user) return null;
	return <TeamPathCard offer={await findTeamPathOffer(user)} />;
}
