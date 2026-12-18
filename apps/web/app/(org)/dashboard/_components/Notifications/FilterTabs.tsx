import clsx from "clsx";
import { type KeyboardEvent, useEffect, useMemo, useRef } from "react";
import { FilterLabels, Filters, type FilterType } from "./Filter";

type FilterTabsProps = {
	activeFilter: FilterType;
	setActiveFilter: (filter: FilterType) => void;
	loading: boolean;
	/** Unread notifications per filter. "all" falls back to the sum. */
	count?: Partial<Record<FilterType, number>>;
};

export const notificationTabId = (filter: FilterType) => `ntab-${filter}`;
export const NOTIFICATIONS_PANEL_ID = "notifications-list";

export const FilterTabs = ({
	activeFilter,
	setActiveFilter,
	loading,
	count,
}: FilterTabsProps) => {
	const scrollContainerRef = useRef<HTMLDivElement>(null);
	const tabRefs = useRef<Partial<Record<FilterType, HTMLButtonElement | null>>>(
		{},
	);
	const counts = useMemo(() => {
		const byFilter = { ...(count ?? {}) };
		if (byFilter.all === undefined) {
			byFilter.all = Filters.filter((filter) => filter !== "all").reduce(
				(sum, filter) => sum + (byFilter[filter] ?? 0),
				0,
			);
		}
		return byFilter;
	}, [count]);

	useEffect(() => {
		const container = scrollContainerRef.current;
		if (!container) return;

		const sync = () => {
			const overflowing = container.scrollWidth > container.clientWidth + 1;
			const atEnd =
				container.scrollLeft + container.clientWidth >=
				container.scrollWidth - 1;
			if (overflowing && !atEnd) container.dataset.overflow = "";
			else delete container.dataset.overflow;
		};

		const handleWheel = (e: WheelEvent) => {
			if (container.scrollWidth <= container.clientWidth) return;
			if (e.ctrlKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
			const atStart = container.scrollLeft <= 0;
			const atEnd =
				container.scrollLeft + container.clientWidth >=
				container.scrollWidth - 1;
			if (e.deltaY < 0 ? atStart : atEnd) return;
			e.preventDefault();
			container.scrollLeft += e.deltaY;
		};

		sync();
		const observer = new ResizeObserver(sync);
		observer.observe(container);
		for (const tab of Object.values(tabRefs.current)) {
			if (tab) observer.observe(tab);
		}
		container.addEventListener("scroll", sync, { passive: true });
		container.addEventListener("wheel", handleWheel, { passive: false });

		return () => {
			observer.disconnect();
			container.removeEventListener("scroll", sync);
			container.removeEventListener("wheel", handleWheel);
		};
	}, []);

	const selectFilter = (filter: FilterType) => {
		setActiveFilter(filter);
		tabRefs.current[filter]?.scrollIntoView({
			block: "nearest",
			inline: "nearest",
		});
	};

	const handleKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
		const index = Filters.indexOf(activeFilter);
		let next: FilterType | undefined;
		if (event.key === "ArrowRight")
			next = Filters[(index + 1) % Filters.length];
		else if (event.key === "ArrowLeft")
			next = Filters[(index - 1 + Filters.length) % Filters.length];
		else if (event.key === "Home") next = Filters[0];
		else if (event.key === "End") next = Filters[Filters.length - 1];
		if (!next) return;
		event.preventDefault();
		selectFilter(next);
		tabRefs.current[next]?.focus({ preventScroll: true });
	};

	return (
		<div
			ref={scrollContainerRef}
			role="tablist"
			aria-label="Filter notifications"
			className="flex relative items-center overflow-x-auto px-3 max-[374px]:px-2 border-b shrink-0 hide-scroll border-app-line scroll-pl-2 scroll-pr-[12%] justify-between min-[480px]:max-lg:justify-start min-[480px]:max-lg:gap-3 [&[data-overflow]]:[mask-image:linear-gradient(to_right,black_88%,transparent)]"
		>
			{Filters.map((filter) => {
				const active = activeFilter === filter;
				const value = loading ? 0 : (counts[filter] ?? 0);
				return (
					<button
						key={filter}
						ref={(node) => {
							tabRefs.current[filter] = node;
						}}
						type="button"
						role="tab"
						id={notificationTabId(filter)}
						aria-selected={active}
						aria-controls={NOTIFICATIONS_PANEL_ID}
						tabIndex={active ? 0 : -1}
						onClick={() => selectFilter(filter)}
						onKeyDown={handleKeyDown}
						className={clsx(
							"relative flex items-center justify-center gap-1 px-1.5 h-11 min-w-10 shrink-0 max-[374px]:px-1 font-medium whitespace-nowrap rounded-md transition-colors duration-150 cursor-pointer text-ui focus-visible:outline-none focus-visible:before:absolute focus-visible:before:inset-x-0 focus-visible:before:inset-y-1.5 focus-visible:before:rounded-md focus-visible:before:border-2 focus-visible:before:border-app-accent",
							active ? "text-fg-1" : "text-fg-2 hover:text-fg-1",
						)}
					>
						{FilterLabels[filter]}
						{value > 0 && (
							<>
								<span
									aria-hidden
									className={clsx(
										"tabular-nums text-micro",
										active ? "text-app-accent-text" : "text-fg-3",
										filter !== "all" && "max-[419px]:hidden",
									)}
								>
									{value > 99 ? "99+" : value}
								</span>
								<span className="sr-only">, {value} unread</span>
							</>
						)}
						{active && (
							<span
								aria-hidden
								className="absolute inset-x-1.5 bottom-0 h-0.5 rounded-full bg-app-accent forced-colors:bg-[Highlight]"
							/>
						)}
					</button>
				);
			})}
		</div>
	);
};
