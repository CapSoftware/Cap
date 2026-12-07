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
import dynamic from "next/dynamic";
import Link from "next/link";
import { useRef, useState } from "react";
import { Icon } from "@/components/app-ui/icon";
import { Tooltip } from "@/components/Tooltip";
import { CAP_CHROME_EXTENSION_URL } from "@/lib/chrome-extension";

// The recorder is heavy and most visits never open it, so it loads on first
// use. Opening the menu starts the download so the dialog is ready on select.
const loadRecorder = () =>
	import("../../caps/components/web-recorder-dialog/web-recorder-dialog").then(
		(mod) => mod.WebRecorderDialog,
	);
const WebRecorderDialog = dynamic(loadRecorder, { ssr: false });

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
	const [recorderMounted, setRecorderMounted] = useState(false);
	const [recorderOpen, setRecorderOpen] = useState(false);
	const openingRecorder = useRef(false);
	const inTabBar = variant === "tabbar";

	const trigger = (
		<DropdownMenuTrigger asChild>
			<button
				type="button"
				aria-label="New Cap"
				className={clsx(
					"flex items-center shadow-app-xs active:scale-[0.98] motion-reduce:active:scale-100 focus-ring",
					// The sidebar trigger stays secondary so each page keeps a single
					// filled primary; the phone tab bar has no other primary.
					inTabBar
						? "justify-center rounded-full size-10 bg-gray-12 text-gray-1 transition-[opacity,transform] duration-150 ease-app hover:opacity-90 data-[state=open]:opacity-90"
						: clsx(
								"rounded-lg border border-app-line-strong bg-app-surface text-fg-1 transition-[background-color,transform] duration-150 ease-app hover:bg-app-sunken data-[state=open]:bg-app-sunken",
								collapsed ? "justify-center size-8" : "gap-2 px-2.5 w-full h-8",
							),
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
					if (menuOpen) loadRecorder().catch(() => {});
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
							setRecorderMounted(true);
							setRecorderOpen(true);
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
			{/* Outside the menu content so it stays mounted after the menu closes,
			    and stays mounted after the dialog closes so an in-progress upload
			    keeps its status bar. */}
			{recorderMounted && (
				<WebRecorderDialog
					open={recorderOpen}
					onOpenChange={setRecorderOpen}
					trigger={null}
				/>
			)}
		</div>
	);
}
