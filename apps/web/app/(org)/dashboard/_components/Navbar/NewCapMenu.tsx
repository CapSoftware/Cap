"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "@cap/ui";
import clsx from "clsx";
import { useCapChromeExtension } from "hooks/useCapChromeExtension";
import { Chrome, Download, Plus, Upload } from "lucide-react";
import Link from "next/link";
import { usePathname } from "next/navigation";
import { useRef } from "react";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { CAP_CHROME_EXTENSION_URL } from "@/lib/chrome-extension";
import { useDashboardContext } from "../../Contexts";
import { loadWebRecorder, openWebRecorder } from "../web-recorder-host";

type Props = {
	collapsed: boolean;
	importHref: string;
	onNavigate?: () => void;
	/** "tabbar" renders the round trigger for the phone tab bar. */
	variant?: "sidebar" | "tabbar";
};

export function NewCapMenu({
	collapsed,
	importHref,
	onNavigate,
	variant = "sidebar",
}: Props) {
	const { isChromeBrowser, isInstalled, openRecorder } =
		useCapChromeExtension();
	const openingRecorder = useRef(false);
	const inTabBar = variant === "tabbar";
	const pathname = usePathname();
	const { user } = useDashboardContext();
	const inLibrary =
		pathname === "/dashboard/caps" || pathname.startsWith("/dashboard/folder/");

	const trigger = (
		<DropdownMenuTrigger asChild>
			<button
				type="button"
				aria-label="New Cap"
				className={clsx(
					"flex items-center shadow-app-xs transition-[background-color,opacity,transform] duration-150 ease-app active:scale-[0.98] motion-reduce:active:scale-100 focus-ring",
					inLibrary || inTabBar
						? "bg-gray-12 text-gray-1 hover:opacity-90 data-[state=open]:opacity-90"
						: "border border-app-line-strong bg-app-surface text-fg-1 hover:bg-app-sunken data-[state=open]:bg-app-sunken",
					inTabBar
						? "justify-center rounded-full size-10"
						: collapsed
							? "justify-center rounded-lg size-8 [@media(pointer:coarse)]:size-10"
							: "gap-2 px-2.5 w-full h-9 rounded-lg [@media(pointer:coarse)]:h-10",
				)}
			>
				<Icon icon={Plus} size={inTabBar ? 20 : 16} />
				{!collapsed && !inTabBar && (
					<span className="font-medium text-ui">New Cap</span>
				)}
			</button>
		</DropdownMenuTrigger>
	);

	return (
		<div
			className={clsx(
				!inTabBar && "mt-3",
				(collapsed || inTabBar) && "flex justify-center",
			)}
		>
			<DropdownMenu
				modal={false}
				onOpenChange={(menuOpen) => {
					if (menuOpen) loadWebRecorder().catch(() => {});
				}}
			>
				{inTabBar ? (
					trigger
				) : (
					<Tooltip disable={!collapsed} content="New Cap" position="right">
						{trigger}
					</Tooltip>
				)}
				<DropdownMenuContent
					align={inTabBar ? "center" : "start"}
					side={inTabBar ? "top" : collapsed ? "right" : "bottom"}
					sideOffset={inTabBar ? 8 : 6}
					collisionPadding={16}
					className="w-60"
					onCloseAutoFocus={(event) => {
						if (openingRecorder.current) {
							openingRecorder.current = false;
							event.preventDefault();
						}
					}}
				>
					<DropdownMenuItem
						onSelect={() => {
							onNavigate?.();
							openingRecorder.current = true;
							openWebRecorder();
						}}
					>
						<span className="flex justify-center items-center size-4 shrink-0">
							<span className="rounded-full size-2.5 bg-app-record shadow-[0_0_0_3px_rgba(229,72,77,0.2)]" />
						</span>
						<span className="flex-1">Record in browser</span>
					</DropdownMenuItem>
					{isInstalled ? (
						<DropdownMenuItem onSelect={openRecorder}>
							<Icon icon={Chrome} size={16} className="text-fg-3" />
							<span className="flex-1">Record with Chrome</span>
						</DropdownMenuItem>
					) : isChromeBrowser ? (
						<DropdownMenuItem asChild>
							<a
								href={CAP_CHROME_EXTENSION_URL}
								target="_blank"
								rel="noopener noreferrer"
							>
								<Icon icon={Chrome} size={16} className="text-fg-3" />
								<span className="flex-1">Add to Chrome</span>
							</a>
						</DropdownMenuItem>
					) : null}
					<DropdownMenuItem asChild>
						<Link href={importHref} onClick={onNavigate}>
							<Icon icon={Upload} size={16} className="text-fg-3" />
							<span className="flex-1">Upload or import</span>
							{!user.isPro && (
								<span className="font-medium text-caption text-app-accent-text">
									Pro
								</span>
							)}
						</Link>
					</DropdownMenuItem>
					<DropdownMenuSeparator />
					<DropdownMenuItem asChild>
						<a
							href="https://cap.so/download"
							target="_blank"
							rel="noopener noreferrer"
						>
							<Icon icon={Download} size={16} className="text-fg-3" />
							<span className="flex-1">Get the desktop app</span>
						</a>
					</DropdownMenuItem>
				</DropdownMenuContent>
			</DropdownMenu>
		</div>
	);
}
