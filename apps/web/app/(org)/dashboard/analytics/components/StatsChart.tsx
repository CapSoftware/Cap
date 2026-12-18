"use client";

import NumberFlow from "@number-flow/react";
import clsx from "clsx";
import Link from "next/link";
import { type ReactNode, useMemo, useState } from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { videoShareUrl } from "@/lib/video-share-url";
import { usePublicEnv } from "@/utils/public-env";
import { useDashboardContext } from "../../Contexts";
import {
	BubbleDoodle,
	EyeDoodle,
	PaperPlaneDoodle,
	ReelDoodle,
	SmileDoodle,
	SquiggleLoader,
} from "./Doodles";
import { formatCompact, type Granularity } from "./format";
import TrafficChart, {
	type ChartPoint,
	METRIC_META,
	type Metric,
} from "./TrafficChart";

interface StatsChartProps {
	counts: Record<Metric, number>;
	data: ChartPoint[];
	isLoading?: boolean;
	capId?: string | null;
	granularity: Granularity;
	animationKey: string;
	/** Names the period for screen readers, such as "last 7 days". */
	rangeLabel?: string;
	/** Replaces the built-in empty-state actions. */
	emptyAction?: ReactNode;
	/** Shown in the empty state when a shorter range is selected. */
	onShowAllTime?: () => void;
}

const DOODLES: Record<Metric, () => ReactNode> = {
	views: () => <EyeDoodle />,
	comments: () => <BubbleDoodle />,
	reactions: () => <SmileDoodle />,
	caps: () => <ReelDoodle />,
};

// Check mark ink per series fill, chosen for 3:1 against the fill. Caps follows
// the theme, so its ink is the surface colour.
const CHECK_INK: Record<Metric, string> = {
	views: "#fff",
	comments: "#1a1a1a",
	reactions: "#1a1a1a",
	caps: "var(--app-surface)",
};

export default function StatsChart({
	counts,
	data,
	isLoading,
	capId,
	granularity,
	animationKey,
	rangeLabel,
	emptyAction,
	onShowAllTime,
}: StatsChartProps) {
	const available: Metric[] = capId
		? ["views", "comments", "reactions"]
		: ["views", "comments", "reactions", "caps"];
	const [selected, setSelected] = useState<Set<Metric>>(
		() => new Set<Metric>(["views", "comments", "reactions"]),
	);

	const withVisibleMetric = (set: Set<Metric>) =>
		available.some((m) => set.has(m)) ? set : new Set<Metric>(["views"]);
	const effective = withVisibleMetric(selected);

	// New Caps is a different scale from views, so it is always plotted alone.
	const toggle = (metric: Metric) => {
		setSelected((prev) => {
			const next = new Set(withVisibleMetric(prev));
			if (next.has(metric)) {
				const visibleCount = available.filter((m) => next.has(m)).length;
				if (visibleCount > 1) next.delete(metric);
				return next;
			}
			if (metric === "caps") return new Set<Metric>(["caps"]);
			next.delete("caps");
			next.add(metric);
			return next;
		});
	};

	const metrics = available.filter((m) => effective.has(m));
	const display = useMemo(
		() => rollUpLongRanges(data, granularity),
		[data, granularity],
	);
	const completeBuckets = Math.max(1, data.length - 1);
	const perUnit = granularity === "hour" ? "an hour" : "a day";

	const hints = useMemo<Record<Metric, string>>(() => {
		const avg = (value: number) => {
			if (value === 0) return "None yet";
			const v = value / completeBuckets;
			const amount =
				v >= 10_000
					? formatCompact(v)
					: v >= 10
						? Math.round(v).toLocaleString()
						: v.toFixed(1).replace(/\.0$/, "");
			return `About ${amount} ${perUnit}`;
		};
		// Without views there is nothing to divide by, so fall back to the rate.
		const per100 = (value: number) => {
			if (value === 0) return "None yet";
			if (counts.views === 0) return avg(value);
			return `${((value / counts.views) * 100).toFixed(1).replace(/\.0$/, "")} per 100 views`;
		};
		return {
			views: avg(counts.views),
			comments: per100(counts.comments),
			reactions: per100(counts.reactions),
			caps: avg(counts.caps),
		};
	}, [counts, completeBuckets, perUnit]);

	const hasActivity = data.some(
		(p) => p.views > 0 || p.comments > 0 || p.reactions > 0 || p.caps > 0,
	);
	const compact = available.length === 3;

	return (
		<section className="overflow-hidden w-full rounded-xl border shadow-app-xs bg-app-surface border-app-line">
			<div
				className={clsx(
					"grid gap-px border-b bg-app-line border-app-line",
					compact ? "grid-cols-3" : "grid-cols-2 md:grid-cols-4",
				)}
			>
				{available.map((metric) => (
					<StatTile
						key={metric}
						metric={metric}
						value={counts[metric]}
						hint={hints[metric]}
						isSelected={effective.has(metric)}
						isLoading={isLoading}
						compact={compact}
						onClick={() => toggle(metric)}
					/>
				))}
			</div>
			<div className="px-3 pt-4 pb-3 sm:px-5">
				{isLoading ? (
					<output className="flex h-[340px] flex-col items-center justify-center gap-3">
						<SquiggleLoader />
						<p className="text-ui text-fg-2">Counting views…</p>
					</output>
				) : !hasActivity ? (
					<div className="flex h-[340px] flex-col items-center justify-center text-center">
						<PaperPlaneDoodle />
						<p className="mt-5 text-title-sm font-medium text-fg-1">
							No views in this period
						</p>
						<p className="mt-1 max-w-sm text-ui text-fg-2 text-pretty">
							{capId
								? "Send this Cap to someone and every view, comment and reaction will land here."
								: "Share a Cap and every view, comment and reaction will land here."}
						</p>
						<div className="flex flex-wrap gap-2 justify-center items-center mt-5">
							{emptyAction ?? <EmptyActions capId={capId} />}
							{onShowAllTime && (
								<AppButton variant="ghost" onClick={onShowAllTime}>
									See all time
								</AppButton>
							)}
						</div>
					</div>
				) : (
					<TrafficChart
						data={display.data}
						metrics={metrics}
						granularity={display.granularity}
						animationKey={`${animationKey}-${display.data.length}-${display.data[0]?.bucket ?? ""}`}
						rangeLabel={rangeLabel}
					/>
				)}
			</div>
		</section>
	);
}

function EmptyActions({ capId }: { capId?: string | null }) {
	const { webUrl } = usePublicEnv();
	const { activeOrganization } = useDashboardContext();

	if (!capId) {
		return (
			<AppButton asChild>
				<Link href="/dashboard/caps">Open My Caps</Link>
			</AppButton>
		);
	}

	const shareUrl = videoShareUrl(
		webUrl,
		capId,
		activeOrganization?.organization,
	);
	const copyLink = async () => {
		try {
			await navigator.clipboard.writeText(shareUrl);
			toast.success("Link copied");
		} catch {
			toast.error("Couldn't copy the link. Try again.");
		}
	};

	return (
		<>
			<AppButton variant="primary" onClick={copyLink}>
				Copy link
			</AppButton>
			<AppButton asChild variant="secondary">
				<a href={shareUrl} target="_blank" rel="noreferrer">
					Open
				</a>
			</AppButton>
		</>
	);
}

const WEEKLY_THRESHOLD = 92;

const rollUpLongRanges = (
	data: ChartPoint[],
	granularity: Granularity,
): { data: ChartPoint[]; granularity: Granularity } => {
	if (granularity !== "day" || data.length <= WEEKLY_THRESHOLD) {
		return { data, granularity };
	}
	const weeks: ChartPoint[] = [];
	for (let end = data.length; end > 0; end -= 7) {
		const chunk = data.slice(Math.max(0, end - 7), end);
		// Weeks are counted back from today, so only the oldest chunk can be
		// short. Drawn, it would read as a dip.
		if (chunk.length < 7) continue;
		const first = chunk[0];
		const last = chunk[chunk.length - 1];
		if (!first || !last) continue;
		weeks.unshift(
			chunk.reduce(
				(acc, point) => ({
					bucket: acc.bucket,
					bucketEnd: acc.bucketEnd,
					views: acc.views + point.views,
					comments: acc.comments + point.comments,
					reactions: acc.reactions + point.reactions,
					caps: acc.caps + point.caps,
				}),
				{
					bucket: first.bucket,
					bucketEnd: last.bucket,
					views: 0,
					comments: 0,
					reactions: 0,
					caps: 0,
				},
			),
		);
	}
	return { data: weeks, granularity: "week" };
};

function StatTile({
	metric,
	value,
	hint,
	isSelected,
	isLoading,
	compact,
	onClick,
}: {
	metric: Metric;
	value: number;
	hint: string;
	isSelected: boolean;
	isLoading?: boolean;
	compact: boolean;
	onClick: () => void;
}) {
	const [hovered, setHovered] = useState(false);
	const meta = METRIC_META[metric];

	return (
		<button
			type="button"
			onClick={onClick}
			onMouseEnter={() => setHovered(true)}
			onMouseLeave={() => setHovered(false)}
			onFocus={() => setHovered(true)}
			onBlur={() => setHovered(false)}
			aria-pressed={isSelected}
			aria-label={
				isLoading
					? meta.label
					: `${meta.label}, ${value.toLocaleString()}, ${hint}`
			}
			data-doodle-hover={hovered ? "" : undefined}
			// The tint is an inset shadow so the tile stays opaque over the
			// hairline grid behind it; the ring is inset for the same reason.
			className={clsx(
				"group relative flex flex-col gap-1 min-w-0 text-left outline-none bg-app-surface transition-shadow duration-150 ease-snap",
				"hover:shadow-[inset_0_0_0_100vmax_var(--app-hover)]",
				"focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent),inset_0_0_0_100vmax_var(--app-hover)]",
				compact ? "px-3 py-3 sm:px-6 sm:py-5" : "px-4 py-4 sm:px-6 sm:py-5",
			)}
		>
			<div className="flex justify-between items-center">
				<div className="flex flex-1 gap-2 items-center min-w-0">
					<span
						className={clsx(
							"-ml-1 size-7 shrink-0 items-center justify-center",
							compact ? "hidden sm:flex" : "hidden min-[400px]:flex",
						)}
					>
						{DOODLES[metric]()}
					</span>
					<span
						className={clsx(
							"text-ui font-medium truncate transition-colors duration-150 ease-snap",
							isSelected ? "text-fg-1" : "text-fg-2",
						)}
					>
						{meta.label}
					</span>
				</div>
				<span
					className={clsx(
						"flex size-4 shrink-0 ml-2 items-center justify-center rounded-[5px] border-[1.5px] transition-colors duration-150 ease-snap",
						!isSelected && "border-gray-9 group-hover:border-gray-11",
					)}
					style={
						isSelected
							? { background: meta.color, borderColor: meta.color }
							: undefined
					}
					aria-hidden="true"
				>
					{isSelected && (
						<svg viewBox="0 0 12 12" className="size-2.5" aria-hidden="true">
							<path
								d="M2.5 6.2 5 8.5 9.5 3.5"
								fill="none"
								stroke={CHECK_INK[metric]}
								strokeWidth={1.8}
								strokeLinecap="round"
								strokeLinejoin="round"
							/>
						</svg>
					)}
				</span>
			</div>
			{isLoading ? (
				<>
					<div className="mt-1.5 h-8 w-20 rounded-md animate-pulse motion-reduce:animate-none bg-app-sunken" />
					<div
						className={clsx(
							"mt-1 h-3.5 w-28 max-w-full rounded animate-pulse motion-reduce:animate-none bg-app-sunken",
							compact && "max-sm:hidden",
						)}
					/>
				</>
			) : (
				<>
					<NumberFlow
						aria-hidden
						value={value}
						format={value >= 10_000 ? { notation: "compact" } : undefined}
						className={clsx(
							"text-title-lg sm:text-display font-semibold tabular-nums transition-colors duration-150 ease-snap",
							isSelected ? "text-fg-1" : "text-fg-2",
						)}
					/>
					<span
						className={clsx(
							"text-ui text-fg-2 truncate",
							compact && "max-sm:hidden",
						)}
					>
						{hint}
					</span>
				</>
			)}
		</button>
	);
}
