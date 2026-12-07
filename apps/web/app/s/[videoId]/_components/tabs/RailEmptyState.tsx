import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { Icon } from "@/components/app-ui/icon";

interface RailEmptyStateProps {
	icon: LucideIcon;
	title: string;
	body?: ReactNode;
	actions?: ReactNode;
	/** A line under the actions, such as an error from one of them. */
	note?: ReactNode;
	/** Spins the icon, for states that resolve on their own. */
	busy?: boolean;
}

/** The one shape for every non-content state in the Summary and Transcript tabs. */
export function RailEmptyState({
	icon,
	title,
	body,
	actions,
	note,
	busy = false,
}: RailEmptyStateProps) {
	return (
		<div className="flex flex-col gap-3 justify-center items-center p-8 text-center lg:h-full">
			<div className="flex justify-center items-center rounded-full size-10 bg-app-sunken text-fg-3">
				<Icon
					icon={icon}
					size={20}
					className={busy ? "motion-safe:animate-spin" : undefined}
				/>
			</div>
			<div className="space-y-1">
				<p
					className="font-medium text-ui text-fg-1"
					role={busy ? "status" : undefined}
				>
					{title}
				</p>
				{body && (
					<p className="mx-auto max-w-[240px] text-caption text-fg-2">{body}</p>
				)}
			</div>
			{actions && (
				<div className="flex gap-2 justify-center pt-1">{actions}</div>
			)}
			{note}
		</div>
	);
}
