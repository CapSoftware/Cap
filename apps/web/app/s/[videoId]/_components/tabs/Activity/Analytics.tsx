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

const Strip = (props: { stats: ReactNode; href?: string }) => (
	<div className="flex flex-none gap-3 justify-between items-center px-4 h-11 border-b border-app-line">
		<dl className="flex gap-4 items-center min-w-0">{props.stats}</dl>
		{props.href && (
			<Link
				href={props.href}
				target="_blank"
				rel="noopener noreferrer"
				className="group inline-flex -mr-1.5 h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-ui font-medium text-fg-2 transition-colors duration-150 hover:bg-app-hover hover:text-fg-1 focus-ring"
			>
				Analytics
				<ArrowUpRight
					className="transition-colors duration-150 size-3.5 text-fg-3 group-hover:text-fg-1"
					aria-hidden
				/>
			</Link>
		)}
	</div>
);

const Stat = (props: {
	icon: StatIcon;
	/** The noun, read as the term: "Views". */
	term: string;
	/** The full phrase, shown on hover: "214 views". */
	title: string;
	children: ReactNode;
}) => (
	<div className="flex gap-1.5 items-center" title={props.title}>
		<dt className="sr-only">{props.term}</dt>
		<props.icon className="size-4 shrink-0 text-fg-3" aria-hidden />
		<dd className="font-medium tabular-nums text-ui text-fg-1">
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
		() => props.comments.filter((c) => c.type !== "emoji").length,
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
					<Stat icon={Eye} term="Views" title={plural(views, "view", "views")}>
						{formatCount.format(views)}
					</Stat>
					<Stat
						icon={MessageCircle}
						term="Comments"
						title={plural(totalComments, "comment", "comments")}
					>
						{formatCount.format(totalComments)}
					</Stat>
					<Stat
						icon={SmilePlus}
						term="Reactions"
						title={plural(totalReactions, "reaction", "reactions")}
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
		<props.icon className="size-4 shrink-0 text-fg-3" aria-hidden />
		<div className="w-5 h-2 rounded-full bg-app-sunken motion-safe:animate-pulse" />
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
