"use client";

import { CircleHelpIcon } from "lucide-react";
import { Icon } from "@/components/app-ui/icon";

interface HowItWorksButtonProps {
	onClick: () => void;
}

export const HowItWorksButton = ({ onClick }: HowItWorksButtonProps) => {
	return (
		<button
			type="button"
			onClick={onClick}
			className="flex h-8 items-center justify-center gap-1.5 self-center rounded-lg px-2 text-caption font-medium text-fg-2 transition-colors duration-150 ease-snap hover:bg-app-hover hover:text-fg-1 focus-ring [@media(pointer:coarse)]:h-10"
		>
			<Icon icon={CircleHelpIcon} size={14} />
			How it works
		</button>
	);
};
