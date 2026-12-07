import clsx from "clsx";
import { Eye, type LucideIcon, MessageCircle, Smile } from "lucide-react";
import Link from "next/link";
import {
	type ComponentProps,
	type ForwardedRef,
	forwardRef,
	type PropsWithChildren,
} from "react";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";

export const capAnalyticsHref = (capId: string) =>
	`/dashboard/analytics?capId=${capId}`;

const capShareHref = (capId: string) => `/s/${capId}`;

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
				<SkeletonItem icon={Eye} />
			) : (
				<Stat
					href={capAnalyticsHref(capId)}
					destination="view analytics"
					icon={Eye}
					count={displayCount}
					label={displayCount === 1 ? "view" : "views"}
				/>
			)}
			{totalComments > 0 && (
				<Stat
					href={capShareHref(capId)}
					destination="open the conversation"
					icon={MessageCircle}
					count={totalComments}
					label={totalComments === 1 ? "comment" : "comments"}
				/>
			)}
			{totalReactions > 0 && (
				<Stat
					href={capShareHref(capId)}
					destination="open the conversation"
					icon={Smile}
					count={totalReactions}
					label={totalReactions === 1 ? "reaction" : "reactions"}
					className={totalComments > 0 ? "max-xl:hidden" : undefined}
				/>
			)}
		</Shell>
	),
	{
		Skeleton: () => (
			<Shell>
				<SkeletonItem icon={Eye} />
			</Shell>
		),
	},
);

const Shell = (props: PropsWithChildren) => (
	<div className="flex gap-2.5 items-center text-caption">{props.children}</div>
);

const Stat = ({
	href,
	destination,
	icon,
	count,
	label,
	className,
}: {
	href: string;
	destination: string;
	icon: LucideIcon;
	count: number;
	label: string;
	className?: string;
}) => (
	<Tooltip
		content={`${count.toLocaleString("en-US")} ${label}`}
		position="bottom"
		delayDuration={150}
	>
		<Link
			href={href}
			aria-label={`${count.toLocaleString("en-US")} ${label}, ${destination}`}
			className={clsx(
				"inline-flex rounded transition-colors duration-150 cursor-pointer text-fg-2 hover:text-fg-1 hit focus-ring",
				className,
			)}
		>
			<IconItem icon={icon}>
				<span className="tabular-nums text-caption">
					{formatCompact(count)}
				</span>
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
		props: { icon: LucideIcon } & Pick<ComponentProps<"div">, "children">,
		ref: ForwardedRef<HTMLDivElement>,
	) => (
		<div ref={ref} className="flex gap-1 items-center">
			<Icon icon={props.icon} size={14} className="text-fg-3" />
			{props.children}
		</div>
	),
);

const SkeletonItem = ({ icon }: { icon: LucideIcon }) => (
	<IconItem icon={icon}>
		<div className="w-3 h-1.5 rounded-full animate-pulse motion-reduce:animate-none bg-app-sunken" />
	</IconItem>
);
