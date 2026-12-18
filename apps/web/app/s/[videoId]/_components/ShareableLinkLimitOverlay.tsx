"use client";

import { buildEnv } from "@cap/env";
import { Logo } from "@cap/ui";
import { Video } from "@cap/web-domain";
import clsx from "clsx";
import { BarChart3, Infinity as InfinityIcon, Share2 } from "lucide-react";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";

const LIMIT = Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH;
const MAX_MINUTES = Video.FREE_PLAN_MAX_RECORDING_SECONDS / 60;

const OWNER_COPY = {
	links: {
		title: "You've run out of shareable links",
		body: `You've used all ${LIMIT} shareable links included with Cap's free plan this month. Upgrade to Cap Pro and this video becomes instantly viewable, along with everything else you record.`,
	},
	duration: {
		title: `This video is longer than ${MAX_MINUTES} minutes`,
		body: `Cap's free plan shares videos up to ${MAX_MINUTES} minutes long. Upgrade to Cap Pro and this video becomes instantly viewable, along with everything else you record.`,
	},
};

const PRO_BENEFITS = [
	{ icon: Share2, label: "Unlimited shareable links" },
	{ icon: InfinityIcon, label: "No recording length limits" },
	{ icon: BarChart3, label: "Analytics, Cap AI and password protection" },
];

export function ShareableLinkLimitOverlay({
	isOwner,
	reason = "links",
	onUpgrade,
	onUpgradeHover,
	className,
}: {
	isOwner: boolean;
	reason?: keyof typeof OWNER_COPY;
	onUpgrade: () => void;
	onUpgradeHover?: () => void;
	className?: string;
}) {
	const copy = OWNER_COPY[reason];
	return (
		// Not justify-center: inside the fixed-height frame that squeezes taller
		// content into itself. my-auto centres the column when it fits and lets
		// it scroll from the top when it doesn't.
		<div
			className={clsx(
				"flex overflow-y-auto overscroll-contain flex-col items-center px-4 py-6 bg-black rounded-xl",
				className,
			)}
		>
			<div className="flex flex-col items-center my-auto w-full max-w-md text-center shrink-0">
				{isOwner ? (
					<>
						<div className="hidden mb-4 sm:block">
							<Logo className="w-auto h-8" white />
						</div>
						<h3 className="font-medium text-white text-title-sm sm:text-title">
							{copy.title}
						</h3>
						<p className="mt-2 max-w-sm text-caption text-white/70 sm:text-body">
							{copy.body}
						</p>
						<ul className="hidden flex-col gap-2 items-start mt-5 sm:flex">
							{PRO_BENEFITS.map(({ icon, label }) => (
								<li key={label} className="flex gap-2.5 items-center">
									<Icon icon={icon} size={16} className="text-white/60" />
									<span className="text-ui text-white/80">{label}</span>
								</li>
							))}
						</ul>
						<AppButton
							variant="primary"
							className="mt-5 max-sm:mt-4 max-sm:h-10"
							onClick={onUpgrade}
							onPointerEnter={onUpgradeHover}
						>
							Upgrade to Cap Pro
						</AppButton>
						<p className="hidden mt-3 text-caption text-white/60 sm:block">
							Videos recorded in Studio mode are saved to your device, free and
							unlimited.
						</p>
					</>
				) : (
					<>
						<h3 className="font-medium text-white text-title-sm sm:text-title">
							This video isn't available yet
						</h3>
						<p className="mt-2 max-w-sm text-caption text-white/70 sm:text-body">
							It plays here once the owner upgrades.
						</p>
						<a
							href={buildEnv.NEXT_PUBLIC_WEB_URL}
							target="_blank"
							rel="noopener noreferrer"
							className="inline-flex items-center px-3 mt-4 h-8 rounded-full transition-colors duration-150 ease-snap text-ui text-white/70 hover:bg-white/10 hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/70 max-sm:h-10"
						>
							Make your own with Cap
							<span className="sr-only"> (opens in a new tab)</span>
						</a>
					</>
				)}
			</div>
		</div>
	);
}
