"use client";

import Link from "next/link";
import { FREE_PLAN_MAX_RECORDING_MINUTES } from "./free-limit-upgrade";

interface FreeLimitNoticeProps {
	onUpgrade: () => void;
	onUpgradeIntent?: () => void;
}

export const FreeLimitNotice = ({
	onUpgrade,
	onUpgradeIntent,
}: FreeLimitNoticeProps) => (
	<p className="px-1 text-xs leading-snug text-center text-gray-11">
		Free recordings in the browser stop at {FREE_PLAN_MAX_RECORDING_MINUTES}{" "}
		minutes. To record longer, use Studio mode in{" "}
		<Link
			href="/download"
			target="_blank"
			rel="noopener noreferrer"
			className="font-medium text-gray-12 underline underline-offset-2 hover:text-blue-11"
		>
			Cap Desktop
		</Link>{" "}
		or{" "}
		<button
			type="button"
			onClick={onUpgrade}
			onPointerEnter={onUpgradeIntent}
			className="font-medium text-gray-12 underline underline-offset-2 hover:text-blue-11"
		>
			upgrade to Pro
		</button>
		.
	</p>
);
