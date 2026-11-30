"use client";

import { ArrowUpRight, Eye, MessageCircle, SmilePlus } from "lucide-react";
import Link from "next/link";
import {
	type ComponentType,
	type ReactNode,
	use,
	useEffect,
	useMemo,
	useState,
} from "react";
import { getVideoAnalytics } from "@/actions/videos/get-analytics";
import { capAnalyticsHref } from "@/app/(org)/dashboard/caps/components/CapCard/CapCardAnalytics";
import type { CommentType } from "../../../Share";

const formatCount = new Intl.NumberFormat("en-US", {
	notation: "compact",
	maximumFractionDigits: 1,
});

const plural = (count: number, one: string, many: string) =>
	`${count.toLocaleString("en-US")} ${count === 1 ? one : many}`;

type StatIcon = ComponentType<{ className?: string; "aria-hidden"?: boolean }>;

/**
 * The strip at the top of the comments panel: how far this Cap has travelled,
 * and the way into the full numbers. Sized and spaced like the tab bar above
 * it so the two read as one header.
 */
const Strip = (props: { stats: ReactNode; href?: string }) => (
	<div className="flex h-11 flex-none items-center justify-between gap-3 border-b border-gray-4 px-4">
		<dl className="flex min-w-0 items-center gap-4">{props.stats}</dl>
		{props.href && (
			<Link
				href={props.href}
				target="_blank"
				rel="noopener noreferrer"
				className="group -mr-1.5 inline-flex shrink-0 items-center gap-1 rounded-full px-2 py-1 text-[13px] font-medium text-gray-11 transition-colors hover:bg-gray-3 hover:text-gray-12 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-9"
			>
				Analytics
				<ArrowUpRight
					className="size-3.5 text-gray-9 transition-colors group-hover:text-gray-12"
					aria-hidden
				/>
			</Link>
		)}
	</div>
);

const Stat = (props: {
	icon: StatIcon;
	label: string;
	children: ReactNode;
}) => (
	<div className="flex items-center gap-1.5" title={props.label}>
		<dt className="sr-only">{props.label}</dt>
		<props.icon className="size-4 shrink-0 text-gray-9" aria-hidden />
		<dd className="text-[13px] font-medium tabular-nums text-gray-12">
			{props.children}
		</dd>
	</div>
);

const Analytics = (props: {
	videoId: string;
	views: MaybePromise<number>;
	comments: CommentType[];
}) => {
	const [views, setViews] = useState(
		props.views instanceof Promise ? use(props.views) : props.views,
	);

	useEffect(() => {
		const fetchAnalytics = async () => {
			try {
				const result = await getVideoAnalytics(props.videoId);

				setViews(result.count);
			} catch (error) {
				console.error("Error fetching analytics:", error);
			}
		};

		fetchAnalytics();
	}, [props.videoId]);

	const totalComments = useMemo(
		() => props.comments.filter((c) => c.type === "text").length,
		[props.comments],
	);

	const totalReactions = useMemo(
		() => props.comments.filter((c) => c.type === "emoji").length,
		[props.comments],
	);

	return (
		<Strip
			href={capAnalyticsHref(props.videoId)}
			stats={
				<>
					<Stat icon={Eye} label={plural(views, "view", "views")}>
						{formatCount.format(views)}
					</Stat>
					<Stat
						icon={MessageCircle}
						label={plural(totalComments, "comment", "comments")}
					>
						{formatCount.format(totalComments)}
					</Stat>
					<Stat
						icon={SmilePlus}
						label={plural(totalReactions, "reaction", "reactions")}
					>
						{formatCount.format(totalReactions)}
					</Stat>
				</>
			}
		/>
	);
};

const StatSkeleton = (props: { icon: StatIcon }) => (
	<div className="flex items-center gap-1.5">
		<props.icon className="size-4 shrink-0 text-gray-7" aria-hidden />
		<div className="h-2 w-5 rounded-full bg-gray-4 animate-pulse" />
	</div>
);

export const AnalyticsSkeleton = () => (
	<Strip
		stats={
			<>
				<StatSkeleton icon={Eye} />
				<StatSkeleton icon={MessageCircle} />
				<StatSkeleton icon={SmilePlus} />
			</>
		}
	/>
);

export default Analytics;
