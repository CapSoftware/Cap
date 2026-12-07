"use client";

import clsx from "clsx";
import { Check } from "lucide-react";
import { usePathname } from "next/navigation";
import { Icon } from "@/components/app-ui/icon";

type CompletedSteps = {
	welcome?: boolean;
	organizationSetup?: boolean;
	customDomain?: boolean;
	inviteTeam?: boolean;
	download?: boolean;
};

const steps = [
	{ path: "/onboarding/welcome", key: "welcome", name: "Welcome" },
	{
		path: "/onboarding/organization-setup",
		key: "organizationSetup",
		name: "Workspace",
	},
	{
		path: "/onboarding/custom-domain",
		key: "customDomain",
		name: "Custom domain",
	},
	{
		path: "/onboarding/invite-team",
		key: "inviteTeam",
		name: "Choose your plan",
	},
	{ path: "/onboarding/download", key: "download", name: "Download" },
] as const;

export default function Stepper({
	completedSteps,
}: {
	completedSteps: CompletedSteps;
}) {
	const currentPath = usePathname();
	const currentIndex = steps.findIndex((step) => step.path === currentPath);
	const current = currentIndex === -1 ? undefined : steps[currentIndex];

	return (
		<>
			{current && (
				<p className="flex gap-2 items-center px-3 mb-8 h-9 rounded-lg border xl:hidden border-app-line bg-app-surface">
					<span className="flex justify-center items-center rounded-full size-5 bg-app-accent-fill text-micro text-white tabular-nums">
						{currentIndex + 1}
					</span>
					<span className="font-medium text-ui text-fg-1">{current.name}</span>
					<span className="text-ui text-fg-2 tabular-nums">
						{currentIndex + 1} of {steps.length}
					</span>
				</p>
			)}

			<ol
				aria-label="Setup progress"
				className="hidden absolute inset-x-0 top-6 items-center px-4 py-3 mx-auto rounded-xl border xl:flex w-fit border-app-line bg-app-surface"
			>
				{steps.map((step, index) => {
					const completed = Boolean(completedSteps[step.key]);
					const isCurrent = step.path === currentPath;
					return (
						<li
							key={step.key}
							aria-current={isCurrent ? "step" : undefined}
							className="flex items-center"
						>
							{index !== 0 && (
								<span
									aria-hidden
									className="mx-3 w-8 h-px bg-app-line-strong"
								/>
							)}
							<span
								className={clsx(
									"flex justify-center items-center rounded-full size-5 shrink-0 text-micro tabular-nums",
									completed
										? "bg-app-accent-soft text-app-accent-text"
										: isCurrent
											? "bg-app-accent-fill text-white"
											: "bg-app-sunken text-fg-2 ring-1 ring-inset ring-app-line",
								)}
							>
								{completed ? (
									<Icon icon={Check} size={12} />
								) : (
									<span aria-hidden>{index + 1}</span>
								)}
							</span>
							<span
								className={clsx(
									"ml-2 whitespace-nowrap text-ui",
									isCurrent ? "font-medium text-fg-1" : "text-fg-2",
								)}
							>
								{step.name}
								{completed && <span className="sr-only">, completed</span>}
							</span>
						</li>
					);
				})}
			</ol>
		</>
	);
}
