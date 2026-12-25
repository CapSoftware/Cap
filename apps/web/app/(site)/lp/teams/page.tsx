import type { Metadata } from "next";
import { LANDING_ROBOTS } from "@/components/pages/lp/content";
import { TeamsLandingPage } from "@/components/pages/lp/TeamsLandingPage";

export const metadata: Metadata = {
	title: "Screen recording for teams | Cap",
	description:
		"Record your screen and camera, share a link the moment you stop, and keep your team's recordings in one workspace.",
	robots: LANDING_ROBOTS,
};

export default function Page() {
	return <TeamsLandingPage />;
}
