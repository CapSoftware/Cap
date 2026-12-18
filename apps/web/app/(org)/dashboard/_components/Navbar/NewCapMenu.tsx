"use client";

import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuGroup,
	DropdownMenuItem,
	DropdownMenuSeparator,
	DropdownMenuTrigger,
} from "@cap/ui";
import clsx from "clsx";
import { ArrowUpRight, Plus, Upload } from "lucide-react";
import Link from "next/link";
import { useMemo, useRef, useState } from "react";
import { Icon } from "@/components/app-ui/icon";
import { useLiquidGlass } from "@/components/app-ui/use-liquid-glass";
import { Tooltip } from "@/components/Tooltip";
import { useDashboardContext } from "../../Contexts";
import { useRecorderOptions } from "../use-recorder-options";
import { loadWebRecorder } from "../web-recorder-host";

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
	const { recorders, installs, app, refreshExtension } = useRecorderOptions();
	const browserFirst = recorders[0]?.id === "browser";
	const glass = useLiquidGlass();
	const inTabBar = variant === "tabbar";
	const side = inTabBar ? "top" : collapsed ? "right" : "bottom";
	const popup = useMemo(() => glass?.createMenuGlass(side), [glass, side]);
	const [open, setOpen] = useState(false);
	function handleOpenChange(next: boolean) {
		setOpen(next);
		if (next) {
			const extensionAvailable = refreshExtension();
			if (browserFirst && !extensionAvailable)
				loadWebRecorder().catch(() => {});
		}
	}
	const openingRecorder = useRef(false);
	const triggerRef = useRef<HTMLButtonElement>(null);
	const { user } = useDashboardContext();

	const trigger = (
		<DropdownMenuTrigger asChild>
			<button
				ref={triggerRef}
				data-glass-host=""
				type="button"
				aria-label="New Cap"
				onPointerDown={(event) => {
					if (event.button === 0 && !event.ctrlKey) event.preventDefault();
				}}
				onClick={(event) => {
					if (!event.ctrlKey) handleOpenChange(!open);
				}}
				className={clsx(
					"new-cap-trigger dashboard-create flex items-center justify-center transition-colors duration-150 ease-app focus-ring",
					inTabBar
						? "rounded-full size-11"
						: collapsed
							? "rounded-[10px] size-8 [@media(pointer:coarse)]:size-10"
							: "gap-2 px-2.5 w-full h-9 rounded-[10px] [@media(pointer:coarse)]:h-10",
				)}
			>
				{glass && popup && <glass.GlassPopupAnchor popup={popup} />}
				<span className="new-cap-content inline-flex items-center gap-2">
					<span className="new-cap-plus inline-flex">
						<Icon icon={Plus} size={inTabBar ? 20 : 16} />
					</span>
					{!collapsed && !inTabBar && (
						<span className="font-medium text-ui">New Cap</span>
					)}
				</span>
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
			<DropdownMenu modal={false} open={open} onOpenChange={handleOpenChange}>
				{inTabBar ? (
					trigger
				) : (
					<Tooltip disable={!collapsed} content="New Cap" position="right">
						{trigger}
					</Tooltip>
				)}
				<DropdownMenuContent
					align={collapsed && !inTabBar ? "start" : "center"}
					side={side}
					sideOffset={inTabBar ? 18 : collapsed ? 11 : 6}
					data-open={open ? "" : undefined}
					data-ending-style={open ? undefined : ""}
					data-glass-popup={popup ? "" : undefined}
					data-glass-skip=""
					collisionPadding={inTabBar ? 10 : 6}
					className="new-cap-menu relative w-[228px] max-w-[calc(100vw-20px)] overflow-visible rounded-[18px] p-0 [@media(prefers-reduced-transparency:reduce)]:before:!bg-app-raised [@media(prefers-reduced-transparency:reduce)]:before:!backdrop-filter-none"
					onPointerDownOutside={(event) => {
						if (
							event.target instanceof Node &&
							triggerRef.current?.contains(event.target)
						) {
							event.preventDefault();
						}
					}}
					onCloseAutoFocus={(event) => {
						if (triggerRef.current?.getAttribute("aria-expanded") === "true") {
							event.preventDefault();
							return;
						}
						if (openingRecorder.current) {
							openingRecorder.current = false;
							event.preventDefault();
						}
					}}
				>
					{glass && popup && <glass.GlassPopupSurface popup={popup} />}
					<div
						data-glass-list=""
						className="new-cap-list custom-scroll relative max-h-[var(--radix-dropdown-menu-content-available-height)] overflow-y-auto overscroll-contain rounded-[inherit] p-1.5"
					>
						<DropdownMenuGroup>
							{recorders.map((recorder) => (
								<DropdownMenuItem
									key={recorder.id}
									className="new-cap-choice"
									textValue={recorder.label}
									onSelect={() => {
										openingRecorder.current = recorder.id === "browser";
										onNavigate?.();
										recorder.open();
									}}
								>
									{recorder.id === "browser" && browserFirst ? (
										<span aria-hidden className="new-cap-record" />
									) : (
										<Icon icon={recorder.icon} size={16} />
									)}
									<span>{recorder.label}</span>
								</DropdownMenuItem>
							))}
							<DropdownMenuItem
								asChild
								className="new-cap-choice"
								textValue="Import or upload"
							>
								<Link href={importHref} onClick={onNavigate}>
									<Icon icon={Upload} size={16} />
									<span>Import or upload</span>
									{!user.isPro &&
										(glass ? (
											<glass.GlassBadge className="new-cap-plan">
												Pro
											</glass.GlassBadge>
										) : (
											<span className="new-cap-plan">Pro</span>
										))}
								</Link>
							</DropdownMenuItem>
						</DropdownMenuGroup>
						{installs.length > 0 && (
							<DropdownMenuSeparator data-glass-item="" className="mx-3 my-1" />
						)}
						{installs.map((install) => (
							<div
								key={install.id}
								className="new-cap-install flex items-center"
							>
								<DropdownMenuItem asChild>
									<a
										href={install.href}
										className="flex-1"
										target="_blank"
										rel="noopener noreferrer"
									>
										<Icon icon={install.icon} size={14} />
										<span className="flex-1">{install.label}</span>
										<Icon
											icon={ArrowUpRight}
											size={12}
											className="new-cap-external"
										/>
									</a>
								</DropdownMenuItem>
								{install.id === "desktop" && (
									<DropdownMenuItem
										aria-label={app.label}
										textValue={app.label}
										className="new-cap-open"
										onSelect={() => {
											onNavigate?.();
											app.open();
										}}
									>
										Open
									</DropdownMenuItem>
								)}
							</div>
						))}
					</div>
				</DropdownMenuContent>
			</DropdownMenu>
		</div>
	);
}
