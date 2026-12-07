import { getCurrentUser } from "@cap/database/auth/session";
import { EntrySurface } from "../entry-surface";
import Bottom from "./components/Bottom";
import Stepper from "./components/Stepper";

export default async function OnboardingLayout({
	children,
}: {
	children: React.ReactNode;
}) {
	const user = await getCurrentUser();
	const completedSteps = user?.onboardingSteps || {};

	return (
		<div
			data-app-surface=""
			className="flex relative flex-col items-center px-4 py-6 w-full min-h-dvh bg-app-bg xl:pt-24"
		>
			<EntrySurface />
			<Stepper completedSteps={completedSteps} />
			<main className="flex flex-col flex-1 justify-center items-center w-full">
				{children}
			</main>
			<Bottom />
		</div>
	);
}
