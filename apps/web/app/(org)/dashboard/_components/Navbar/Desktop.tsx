"use client";
import clsx from "clsx";
import { motion, useReducedMotion } from "framer-motion";
import { useDetectPlatform } from "hooks/useDetectPlatform";
import { PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { useEffect, useMemo } from "react";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { useDashboardContext } from "../../Contexts";
import { DashboardContext } from "../../DashboardContext";
import AdminNavItems from "./Items";
import { useMinWidth } from "./use-min-width";

export const DesktopNav = () => {
	const dashboard = useDashboardContext();
	const { toggleSidebarCollapsed, sidebarCollapsed } = dashboard;
	const { platform } = useDetectPlatform();
	const cmdSymbol = platform === "macos" ? "⌘" : "Ctrl";
	const reduceMotion = useReducedMotion();
	// Tablets (768 to 1023) get the rail, always collapsed.
	const wide = useMinWidth(1024);
	const collapsed = sidebarCollapsed || !wide;

	const railContext = useMemo(
		() =>
			collapsed === sidebarCollapsed
				? dashboard
				: { ...dashboard, sidebarCollapsed: collapsed },
		[collapsed, sidebarCollapsed, dashboard],
	);

	useEffect(() => {
		if (!wide) return;
		const handleKeyDown = (event: KeyboardEvent) => {
			if (
				event.key === "s" &&
				(event.metaKey || event.ctrlKey) &&
				event.shiftKey
			) {
				event.preventDefault();
				toggleSidebarCollapsed();
			}
		};
		window.addEventListener("keydown", handleKeyDown);
		return () => window.removeEventListener("keydown", handleKeyDown);
	}, [toggleSidebarCollapsed, wide]);

	return (
		<motion.aside
			initial={false}
			animate={{ width: collapsed ? 64 : 240 }}
			transition={
				reduceMotion
					? { duration: 0 }
					: { type: "tween", duration: 0.2, ease: [0.32, 0.72, 0, 1] }
			}
			className="hidden relative z-50 h-full shrink-0 will-change-[width] md:flex md:max-lg:!w-16 group"
		>
			<div className="flex flex-col mx-auto w-full h-full">
				{wide && (
					<Tooltip
						kbd={[cmdSymbol, "Shift", "S"]}
						position="right"
						content={sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
					>
						<button
							type="button"
							aria-label={
								sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"
							}
							onClick={toggleSidebarCollapsed}
							className={clsx(
								"flex absolute z-10 justify-center items-center opacity-0 transition-[opacity,background-color,color] duration-150 ease-snap text-fg-3 hover:text-fg-1 group-hover:opacity-100 focus-visible:opacity-100 focus-ring",
								sidebarCollapsed
									? "-right-4 top-[10px] rounded-full size-8"
									: "hit right-4 top-[15px] rounded-md size-7 hover:bg-app-hover",
							)}
						>
							{sidebarCollapsed ? (
								// A small circle on the rail's edge inside a full-size hit area.
								<span className="flex justify-center items-center rounded-full border size-5 border-app-line bg-app-surface shadow-app-xs">
									<Icon icon={PanelLeftOpen} size={12} />
								</span>
							) : (
								<Icon icon={PanelLeftClose} size={16} />
							)}
						</button>
					</Tooltip>
				)}
				<div className="pt-3" />
				<div className="flex overflow-hidden flex-col flex-grow min-h-0">
					<div className="flex flex-col px-2.5 h-full min-h-0">
						<DashboardContext.Provider value={railContext}>
							<AdminNavItems />
						</DashboardContext.Provider>
					</div>
				</div>
			</div>
		</motion.aside>
	);
};

export default DesktopNav;
