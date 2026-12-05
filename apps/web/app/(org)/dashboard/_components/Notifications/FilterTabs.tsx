import clsx from "clsx";
import { motion } from "framer-motion";
import { useEffect, useMemo, useRef } from "react";
import { FilterLabels, Filters, type FilterType } from "./Filter";

type FilterTabsProps = {
	activeFilter: FilterType;
	setActiveFilter: (filter: FilterType) => void;
	loading: boolean;
	count?: Record<Exclude<FilterType, "all">, number>;
};

export const FilterTabs = ({
	activeFilter,
	setActiveFilter,
	loading,
	count,
}: FilterTabsProps) => {
	const scrollContainerRef = useRef<HTMLDivElement>(null);
	const totalCount = useMemo(() => {
		return Object.values(count ?? {}).reduce((acc, val) => acc + val, 0);
	}, [count]);

	useEffect(() => {
		const container = scrollContainerRef.current;
		if (!container) return;

		const handleWheel = (e: WheelEvent) => {
			// Only hijack vertical scroll if not already scrolling horizontally
			if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
			if (!e.ctrlKey) {
				e.preventDefault();
			}
			container.scrollLeft += e.deltaY;
		};

		container.addEventListener("wheel", handleWheel, { passive: false });

		return () => {
			container.removeEventListener("wheel", handleWheel);
		};
	}, []);

	return (
		<div
			ref={scrollContainerRef}
			className="flex isolate overflow-x-auto relative gap-3.5 items-center px-4 border-b hide-scroll border-app-line [mask-image:linear-gradient(to_right,black_88%,transparent)]"
		>
			{Filters.map((filter) => (
				<div key={filter} className="relative min-w-fit">
					<button
						type="button"
						onClick={() => setActiveFilter(filter)}
						className="flex relative gap-1.5 items-center px-1 -mx-1 py-3 rounded-md cursor-pointer group bg-transparent border-0 focus-visible:outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--blue-9)]"
					>
						<p
							className={clsx(
								"text-ui font-medium transition-colors",
								activeFilter === filter
									? "text-fg-1"
									: "text-fg-3 group-hover:text-fg-2",
							)}
						>
							{FilterLabels[filter]}
						</p>
						<div className="flex justify-center items-center px-1 h-4 rounded min-w-4 bg-app-sunken">
							{loading ? (
								<span className="size-1.5 rounded-full bg-gray-10" />
							) : (
								<p
									className={clsx(
										"text-[10px] font-medium tabular-nums transition-colors",
										activeFilter === filter ? "text-fg-1" : "text-fg-3",
									)}
								>
									{filter === "all" ? totalCount : (count?.[filter] ?? 0)}
								</p>
							)}
						</div>
					</button>

					{/* Indicator */}
					{activeFilter === filter && (
						<motion.div
							layoutId="indicator"
							className="absolute right-0 bottom-0 w-full h-0.5 rounded-full bg-fg-1"
							transition={{ ease: "easeOut", duration: 0.2 }}
						/>
					)}
				</div>
			))}
		</div>
	);
};
