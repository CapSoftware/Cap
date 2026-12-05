"use client";
import clsx from "clsx";
import { motion } from "framer-motion";
import { useDetectPlatform } from "hooks/useDetectPlatform";
import { PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { useEffect } from "react";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { useDashboardContext } from "../../Contexts";
import AdminNavItems from "./Items";

export const DesktopNav = () => {
	const { toggleSidebarCollapsed, sidebarCollapsed } = useDashboardContext();
	const { platform } = useDetectPlatform();
	const cmdSymbol = platform === "macos" ? "⌘" : "Ctrl";

	useEffect(() => {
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
	}, [toggleSidebarCollapsed]);

	return (
		<motion.aside
			initial={false}
			animate={{
				width: sidebarCollapsed ? 64 : 240,
				transition: {
					duration: 0.6,
					type: "spring",
					bounce: 0.25,
				},
			}}
			className={clsx(
				"hidden relative z-50 flex-1 h-full [grid-area:sidebar] will-change-[width] lg:flex group",
			)}
		>
			<div className="flex flex-col mx-auto w-full h-full">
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
							"flex absolute z-10 justify-center items-center transition-[opacity,background-color] text-fg-3 hover:text-fg-1 focus-visible:opacity-100 focus-visible:outline-none focus-visible:shadow-app-ring",
							sidebarCollapsed
								? "-right-2.5 top-4 rounded-full border opacity-0 size-5 border-app-line bg-app-surface shadow-app-xs group-hover:opacity-100"
								: "right-4 top-[15px] rounded-md opacity-0 size-7 hover:bg-app-hover group-hover:opacity-100",
						)}
					>
						<Icon
							icon={sidebarCollapsed ? PanelLeftOpen : PanelLeftClose}
							size={sidebarCollapsed ? 12 : 16}
						/>
					</button>
				</Tooltip>
				<div className="pt-3" />
				<div className="flex overflow-hidden flex-col flex-grow min-h-0">
					<div className="flex flex-col px-2.5 h-full min-h-0">
						<AdminNavItems />
					</div>
				</div>
			</div>
		</motion.aside>
	);
};

export default DesktopNav;
