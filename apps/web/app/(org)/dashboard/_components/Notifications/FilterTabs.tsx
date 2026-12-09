import clsx from "clsx";
import { motion, useReducedMotion } from "framer-motion";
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
	const reduceMotion = useReducedMotion();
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

	// The row fits at 400px once zero counts are hidden. Fade the trailing
	// edge and take over the wheel only when it actually overflows.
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
			if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
			if (!e.ctrlKey) e.preventDefault();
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
			className="flex isolate overflow-x-auto relative gap-1 items-center px-3 border-b shrink-0 hide-scroll border-app-line scroll-pl-3 scroll-pr-[12%] [&[data-overflow]]:[mask-image:linear-gradient(to_right,black_88%,transparent)]"
		>
			{Filters.map((filter) => {
				const active = activeFilter === filter;
				const value = loading ? 0 : (counts[filter] ?? 0);
				return (
					<div key={filter} className="relative shrink-0">
						<button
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
								"flex items-center px-2 h-10 font-medium whitespace-nowrap rounded-md transition-colors duration-150 cursor-pointer text-ui focus:outline-none focus-visible:outline focus-visible:outline-2 focus-visible:[outline-offset:-2px] focus-visible:outline-[var(--app-accent)]",
								active ? "text-fg-1" : "text-fg-2 hover:text-fg-1",
							)}
						>
							{FilterLabels[filter]}
							{value > 0 && (
								<>
									<span
										aria-hidden
										className="ml-1 tabular-nums text-micro text-app-accent-text"
									>
										{value}
									</span>
									<span className="sr-only">, {value} unread</span>
								</>
							)}
						</button>

						{active && (
							<motion.div
								layoutId="notification-filter-indicator"
								className="absolute inset-x-2 bottom-0 h-0.5 rounded-full bg-fg-1"
								transition={
									reduceMotion
										? { duration: 0 }
										: { duration: 0.15, ease: [0.23, 1, 0.32, 1] }
								}
							/>
						)}
					</div>
				);
			})}
		</div>
	);
};
