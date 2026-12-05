import type { IconDefinition } from "@fortawesome/free-solid-svg-icons";
import { faComment } from "@fortawesome/free-solid-svg-icons/faComment";
import { faEye } from "@fortawesome/free-solid-svg-icons/faEye";
import { faSmile } from "@fortawesome/free-solid-svg-icons/faSmile";
import Link from "next/link";
import {
	type ComponentProps,
	type ForwardedRef,
	forwardRef,
	type PropsWithChildren,
} from "react";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { Tooltip } from "@/components/Tooltip";

export const capAnalyticsHref = (capId: string) =>
	`/dashboard/analytics?capId=${capId}`;

interface CapCardAnalyticsProps {
	capId: string;
	displayCount: number;
	totalComments: number;
	isLoadingAnalytics: boolean;
	totalReactions: number;
	isOwner?: boolean;
}

export const CapCardAnalytics = Object.assign(
	({
		capId,
		displayCount,
		totalComments,
		totalReactions,
		isLoadingAnalytics,
	}: CapCardAnalyticsProps) => (
		<Shell>
			{isLoadingAnalytics ? (
				<SkeletonItem icon={faEye} />
			) : (
				<Stat
					capId={capId}
					icon={faEye}
					count={displayCount}
					label={displayCount === 1 ? "view" : "views"}
				/>
			)}
			{totalComments > 0 && (
				<Stat
					capId={capId}
					icon={faComment}
					count={totalComments}
					label={totalComments === 1 ? "comment" : "comments"}
				/>
			)}
			{totalReactions > 0 && (
				<Stat
					capId={capId}
					icon={faSmile}
					count={totalReactions}
					label={totalReactions === 1 ? "reaction" : "reactions"}
				/>
			)}
		</Shell>
	),
	{
		Skeleton: () => (
			<Shell>
				<SkeletonItem icon={faEye} />
			</Shell>
		),
	},
);

const Shell = (props: PropsWithChildren) => (
	<div className="flex gap-2.5 items-center text-xs">{props.children}</div>
);

const Stat = ({
	capId,
	icon,
	count,
	label,
}: {
	capId: string;
	icon: IconDefinition;
	count: number;
	label: string;
}) => (
	<Tooltip
		content={`${count.toLocaleString("en-US")} ${label}`}
		delayDuration={150}
	>
		<Link
			href={capAnalyticsHref(capId)}
			aria-label={`${count.toLocaleString("en-US")} ${label}, view analytics`}
			className="inline-flex rounded transition-colors cursor-pointer text-gray-10 hover:text-gray-12 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-8"
		>
			<IconItem icon={icon}>
				<span className="text-xs tabular-nums">{formatCompact(count)}</span>
			</IconItem>
		</Link>
	</Tooltip>
);

const compactFormatter = new Intl.NumberFormat("en-US", {
	notation: "compact",
	maximumFractionDigits: 1,
});

const formatCompact = (value: number) =>
	value < 1000 ? String(value) : compactFormatter.format(value);

const IconItem = forwardRef(
	(
		props: { icon: IconDefinition } & Pick<ComponentProps<"div">, "children">,
		ref: ForwardedRef<HTMLDivElement>,
	) => (
		<div ref={ref} className="flex gap-1 items-center">
			<FontAwesomeIcon className="text-gray-8 size-3" icon={props.icon} />
			{props.children}
		</div>
	),
);

const SkeletonItem = ({ icon }: { icon: IconDefinition }) => (
	<IconItem icon={icon}>
		<div className="w-3 h-1.5 rounded-full animate-pulse bg-gray-5" />
	</IconItem>
);
