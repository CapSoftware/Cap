"use client";

import * as DialogPrimitive from "@radix-ui/react-dialog";
import { LayoutGroup } from "framer-motion";
import { Menu, X } from "lucide-react";
import { usePathname } from "next/navigation";
import { type ReactNode, type Ref, useEffect, useMemo, useState } from "react";
import { Icon } from "@/components/app-ui/icon";
import { useDashboardContext } from "../../Contexts";
import { DashboardContext } from "../../DashboardContext";
import NavItems from "./Items";
import { useMinWidth } from "./use-min-width";

// Phone navigation: a menu button in the top bar that opens the full sidebar
// as a drawer. Tablets and desktops show the rail instead.
export const MobileNavMenu = ({
	renderAccount,
	triggerRef,
}: {
	triggerRef: Ref<HTMLButtonElement>;
	renderAccount: (close: () => void) => ReactNode;
}) => {
	const [open, setOpen] = useState(false);
	const showRail = useMinWidth(768);
	const pathname = usePathname();
	const dashboard = useDashboardContext();
	const drawerContext = useMemo(
		() => ({ ...dashboard, sidebarCollapsed: false }),
		[dashboard],
	);

	useEffect(() => {
		if (!pathname) return;
		setOpen(false);
	}, [pathname]);

	useEffect(() => {
		if (showRail) setOpen(false);
	}, [showRail]);

	const close = () => setOpen(false);

	return (
		<DialogPrimitive.Root open={open} onOpenChange={setOpen}>
			<DialogPrimitive.Trigger asChild>
				<button
					type="button"
					ref={triggerRef}
					aria-label="Open navigation"
					className="flex justify-center items-center rounded-lg transition-colors duration-150 ease-snap size-10 shrink-0 text-fg-2 hover:bg-app-hover hover:text-fg-1 data-[state=open]:bg-app-press focus-ring md:hidden"
				>
					<Icon icon={Menu} size={20} />
				</button>
			</DialogPrimitive.Trigger>
			<DialogPrimitive.Portal>
				<DialogPrimitive.Overlay className="fixed inset-0 z-[80] bg-black/40 data-[state=open]:animate-in data-[state=open]:fade-in-0 data-[state=closed]:animate-out data-[state=closed]:fade-out-0 duration-200 motion-reduce:animate-none md:hidden" />
				<DialogPrimitive.Content
					aria-describedby={undefined}
					onCloseAutoFocus={(event) => {
						if (!showRail) return;
						event.preventDefault();
						document
							.getElementById("dashboard-main")
							?.focus({ preventScroll: true });
					}}
					className="flex fixed inset-y-0 right-0 z-[80] flex-col px-3 pt-3 border-l outline-none w-[min(300px,85vw)] bg-app-surface border-app-line shadow-app-pop pb-[max(12px,env(safe-area-inset-bottom))] data-[state=open]:animate-in data-[state=open]:slide-in-from-right-full data-[state=closed]:animate-out data-[state=closed]:slide-out-to-right-full duration-200 ease-snap motion-reduce:animate-none md:hidden"
				>
					<div className="flex gap-2 justify-between items-center mb-2 shrink-0">
						<DialogPrimitive.Title className="sr-only">
							Navigation
						</DialogPrimitive.Title>
						{renderAccount(close)}
						<DialogPrimitive.Close asChild>
							<button
								type="button"
								aria-label="Close navigation"
								className="flex shrink-0 justify-center items-center rounded-lg transition-colors duration-150 ease-snap size-10 text-fg-2 hover:bg-app-hover hover:text-fg-1 focus-ring"
							>
								<Icon icon={X} size={20} />
							</button>
						</DialogPrimitive.Close>
					</div>
					<div className="flex flex-col flex-1 min-h-0">
						{/* Keeps the active-row highlight from animating across from the
						    hidden rail. */}
						{/* biome-ignore lint/correctness/useUniqueElementIds: a framer-motion layout group name, not a DOM id. */}
						<LayoutGroup id="mobile-nav">
							<DashboardContext.Provider value={drawerContext}>
								<NavItems toggleMobileNav={close} />
							</DashboardContext.Provider>
						</LayoutGroup>
					</div>
				</DialogPrimitive.Content>
			</DialogPrimitive.Portal>
		</DialogPrimitive.Root>
	);
};

export default MobileNavMenu;
