import { getCurrentUser } from "@cap/database/auth/session";
import type { Metadata } from "next";
import { LANDING_ROBOTS } from "@/components/pages/lp/content";
import { LoomLandingPage } from "@/components/pages/lp/LoomLandingPage";

export const dynamic = "force-dynamic";

export const metadata: Metadata = {
	title: "Switch from Loom to Cap",
	description:
		"Import your Loom library, keep recordings in storage you own, and pay less per seat than Loom Business.",
	robots: LANDING_ROBOTS,
};

export default async function Page() {
	const user = await getCurrentUser();
	return <LoomLandingPage signedIn={Boolean(user)} />;
}
