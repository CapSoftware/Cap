"use client";

import { buildEnv } from "@cap/env";
import {
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuRadioGroup,
	DropdownMenuRadioItem,
	DropdownMenuSeparator,
	DropdownMenuSub,
	DropdownMenuSubContent,
	DropdownMenuSubTrigger,
	DropdownMenuTrigger,
} from "@cap/ui";
import { useClickAway } from "@uidotdev/usehooks";
import clsx from "clsx";
import { AnimatePresence } from "framer-motion";
import {
	Bell,
	ChevronLeft,
	ExternalLink,
	Monitor,
	Moon,
	MoreVertical,
	Sun,
} from "lucide-react";
import Link from "next/link";
import { usePathname } from "next/navigation";
import { signOut } from "next-auth/react";
import {
	cloneElement,
	type MutableRefObject,
	type ReactElement,
	type ReactNode,
	type RefObject,
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { flushSync } from "react-dom";
import Notifications from "@/app/(org)/dashboard/_components/Notifications";
import { openMessenger } from "@/app/Layout/messenger-events";
import { resetUser } from "@/app/utils/analytics";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import {
	type ThemePreference,
	useDashboardContext,
	useThemePreference,
} from "../../Contexts";
import {
	ArrowUpIcon,
	DownloadIcon,
	LogoutIcon,
	MessageCircleMoreIcon,
	ReferIcon,
	SettingsGearIcon,
} from "../AnimatedIcons";
import { dashboardTitle } from "../dashboard-titles";
import {
	TOP_BAR_TITLE_SLOT_ID,
	TopBarCrumbSeparator,
	useTopBarTitleWidth,
} from "../TopBarTitle";
import { nextCompactSearch } from "../top-bar-search-fit";
import { DashboardSearch } from "./DashboardSearch";
import { MobileNavMenu } from "./Mobile";
import { useMinWidth } from "./use-min-width";

const NOTIFICATIONS_PANEL_ID = "notifications-panel";

const THEME_OPTIONS: { value: ThemePreference; label: string }[] = [
	{ value: "light", label: "Light" },
	{ value: "dark", label: "Dark" },
	{ value: "system", label: "System" },
];

const Top = () => {
	const { activeSpace, anyNewNotifications, user, setUpgradeModalOpen } =
		useDashboardContext();
	const [toggleNotifications, setToggleNotifications] = useState(false);
	const [hasUnread, setHasUnread] = useState(anyNewNotifications);
	const navTrigger = useRef<HTMLButtonElement>(null);
	const bellRef = useRef<HTMLButtonElement>(null);
	const wide = useMinWidth(1024);

	const pathname = usePathname();

	const crumbs = dashboardTitle(pathname);
	const parent = crumbs.at(-2);
	const { width: slotTitleWidth } = useTopBarTitleWidth();
	const rowRef = useRef<HTMLDivElement>(null);
	const titleBoxRef = useRef<HTMLDivElement>(null);
	const titleMeasureRef = useRef<HTMLSpanElement>(null);
	const searchRef = useRef<HTMLDivElement>(null);
	const [compactSearch, setCompactSearch] = useState(false);
	const measuredTitle = activeSpace
		? `Spaces / ${activeSpace.name}`
		: crumbs.map((crumb) => crumb.label).join(" / ");

	const fitSearch = useCallback(() => {
		const box = titleBoxRef.current;
		const search = searchRef.current;
		if (!box || !search || search.offsetWidth === 0) return;
		const slot = document.getElementById(TOP_BAR_TITLE_SLOT_ID);
		const titleWidth = slot?.childElementCount
			? slotTitleWidth
			: (titleMeasureRef.current?.offsetWidth ?? 0) + (activeSpace ? 28 : 0);
		const fullSearchWidth = Math.min(
			320,
			Math.max(232, window.innerWidth * 0.23),
		);
		const roomWithFullSearch =
			box.clientWidth + search.offsetWidth - fullSearchWidth;
		setCompactSearch((compact) =>
			nextCompactSearch(compact, titleWidth, roomWithFullSearch),
		);
	}, [slotTitleWidth, activeSpace]);

	useLayoutEffect(() => {
		fitSearch();
	});

	useEffect(() => {
		setHasUnread(anyNewNotifications);
	}, [anyNewNotifications]);

	useEffect(() => {
		const row = rowRef.current;
		if (!row) return;
		const observer = new ResizeObserver(() => fitSearch());
		observer.observe(row);
		return () => observer.disconnect();
	}, [fitSearch]);

	const notificationsRef: MutableRefObject<HTMLDivElement> = useClickAway(
		(e) => {
			if (bellRef.current && !bellRef.current.contains(e.target as Node)) {
				setToggleNotifications(false);
			}
		},
	);

	return (
		<div
			ref={rowRef}
			className={clsx(
				"flex relative justify-between items-center py-2 pr-2 pl-3 w-full min-h-14 border-b shrink-0 border-app-line bg-app-surface md:gap-2 md:pl-4 md:border-transparent md:bg-transparent lg:gap-3 lg:h-14 lg:py-0 lg:pl-8 lg:pr-3",
				toggleNotifications ? "z-[60]" : "z-40",
			)}
		>
			<div
				ref={titleBoxRef}
				className="flex flex-col flex-1 justify-center min-w-0"
			>
				<span
					ref={titleMeasureRef}
					aria-hidden
					className="absolute invisible font-medium whitespace-nowrap pointer-events-none text-title-sm lg:text-title"
				>
					{measuredTitle}
				</span>
				<div className="flex items-center w-full min-w-0 font-medium text-title-sm text-fg-1 lg:text-title">
					<div
						id={TOP_BAR_TITLE_SLOT_ID}
						className="flex flex-1 items-center min-w-0 peer empty:hidden"
					/>
					{!activeSpace && parent?.href && (
						<Link
							href={parent.href}
							aria-label={`Back to ${parent.label}`}
							className="hit flex shrink-0 items-center justify-center -ml-1 mr-1 size-7 rounded-md text-fg-2 hover:text-fg-1 focus-ring md:hidden peer-[:not(:empty)]:hidden"
						>
							<Icon icon={ChevronLeft} size={16} />
						</Link>
					)}
					<h1 className="flex items-center min-w-0 font-medium text-title-sm max-[359px]:text-body lg:text-title peer-[:not(:empty)]:hidden">
						{activeSpace ? (
							<>
								<Link
									href="/dashboard/spaces/browse"
									className="hidden rounded-md transition-colors duration-150 ease-snap text-fg-2 shrink-0 hover:text-fg-1 focus-ring lg:inline"
								>
									Spaces
								</Link>
								<span className="hidden lg:contents">
									<TopBarCrumbSeparator />
								</span>
								<SignedImageUrl
									image={activeSpace.iconUrl}
									name={activeSpace.name}
									letterClass="text-xs"
									className="dashboard-space-icon relative flex-shrink-0 self-start mt-0.5 mr-2 size-5 lg:self-auto lg:mt-0"
								/>
								<span className="min-w-0 text-fg-1 [overflow-wrap:anywhere] max-lg:line-clamp-2 lg:truncate">
									{activeSpace.name}
								</span>
							</>
						) : (
							crumbs.map((crumb, index) => {
								const isLast = index === crumbs.length - 1;
								return (
									<span
										key={crumb.label}
										className={clsx(
											"items-center",
											isLast ? "flex min-w-0" : "hidden shrink-0 md:flex",
										)}
									>
										{index > 0 && (
											<span className="hidden md:contents">
												<TopBarCrumbSeparator />
											</span>
										)}
										{isLast || !crumb.href ? (
											<span
												className={clsx(
													"[overflow-wrap:anywhere] max-lg:line-clamp-2 lg:truncate",
													isLast ? "text-fg-1" : "text-fg-2",
												)}
											>
												{crumb.label}
											</span>
										) : (
											<Link
												href={crumb.href}
												className="rounded-md transition-colors duration-150 ease-snap text-fg-2 hover:text-fg-1 focus-ring"
											>
												{crumb.label}
											</Link>
										)}
									</span>
								);
							})
						)}
					</h1>
				</div>
			</div>
			<div
				ref={searchRef}
				className={clsx(
					"flex justify-end shrink-0",
					wide && !compactSearch && "lg:w-[clamp(232px,23vw,320px)]",
				)}
			>
				<DashboardSearch compact={compactSearch || !wide} />
			</div>
			<div className="flex gap-0.5 justify-end items-center shrink-0 lg:gap-1.5">
				{/* Phones have no sidebar, so its Upgrade card would never show. */}
				{buildEnv.NEXT_PUBLIC_IS_CAP && !user.isPro && (
					<AppButton
						variant="primary"
						size="sm"
						className="hit mr-1 h-8 md:hidden"
						onClick={() => setUpgradeModalOpen(true)}
					>
						Upgrade
					</AppButton>
				)}
				<div className="flex relative">
					<button
						type="button"
						data-state={toggleNotifications ? "open" : "closed"}
						ref={bellRef}
						onClick={() => setToggleNotifications(!toggleNotifications)}
						aria-label={
							hasUnread ? "Notifications, new activity" : "Notifications"
						}
						aria-haspopup="dialog"
						aria-expanded={toggleNotifications}
						aria-controls={
							toggleNotifications ? NOTIFICATIONS_PANEL_ID : undefined
						}
						className="flex relative justify-center items-center rounded-full transition-colors duration-150 ease-snap size-10 text-fg-2 hover:bg-app-hover hover:text-fg-1 data-[state=open]:bg-app-press data-[state=open]:text-fg-1 focus-ring lg:size-8"
					>
						{hasUnread && (
							<span
								aria-hidden
								className="absolute top-1.5 right-1.5 lg:top-1 lg:right-1"
							>
								<span className="block relative">
									<span className="absolute inset-0 rounded-full opacity-75 size-2 bg-app-accent motion-safe:animate-[ping_1s_cubic-bezier(0,0,0.2,1)_3]" />
									<span className="block relative rounded-full ring-2 size-2 bg-app-accent ring-app-surface" />
								</span>
							</span>
						)}
						<Icon icon={Bell} size={16} />
					</button>
					<AnimatePresence>
						{toggleNotifications && (
							<Notifications
								key="notifications-panel"
								ref={notificationsRef}
								id={NOTIFICATIONS_PANEL_ID}
								onClose={() => setToggleNotifications(false)}
								onMarkedRead={() => setHasUnread(false)}
							/>
						)}
					</AnimatePresence>
				</div>
				<MobileNavMenu
					triggerRef={navTrigger}
					renderAccount={(close) => <User onNavigate={close} />}
				/>
				<User navTrigger={navTrigger} />
			</div>
		</div>
	);
};

type AnimatedIconHandle = {
	startAnimation: () => void;
	stopAnimation: () => void;
};

type AnimatedIconElement = ReactElement<{
	ref: RefObject<AnimatedIconHandle | null>;
	className?: string;
	size?: number;
}>;

const User = ({
	onNavigate,
	navTrigger,
}: {
	onNavigate?: () => void;
	navTrigger?: RefObject<HTMLButtonElement | null>;
}) => {
	const [open, setOpen] = useState(false);
	const showRail = useMinWidth(768);
	const hidden = !onNavigate && !showRail;
	useEffect(() => {
		if (hidden) setOpen(false);
	}, [hidden]);
	const {
		user,
		setUpgradeModalOpen,
		referClickedState,
		setReferClickedStateHandler,
	} = useDashboardContext();
	const { preference, setPreference } = useThemePreference();
	const displayName = user.name ?? "User";
	const themeLabel =
		THEME_OPTIONS.find((option) => option.value === preference)?.label ??
		"System";

	const chooseTheme = (value: string) => {
		const next = THEME_OPTIONS.find((option) => option.value === value)?.value;
		if (!next || next === preference) return;
		if (document.startViewTransition) {
			// "System" resolves the theme in an effect, so the update is flushed
			// inside the transition for its new state to be captured.
			document.startViewTransition(() => {
				flushSync(() => setPreference(next));
			});
		} else {
			setPreference(next);
		}
	};

	const themeChoices = (
		<DropdownMenuRadioGroup
			aria-label="Theme"
			value={preference}
			onValueChange={chooseTheme}
		>
			{THEME_OPTIONS.map((option) => (
				<DropdownMenuRadioItem
					key={option.value}
					value={option.value}
					className={MENU_ROW_SIZE}
				>
					{option.label}
				</DropdownMenuRadioItem>
			))}
		</DropdownMenuRadioGroup>
	);

	return (
		<DropdownMenu modal={false} open={open} onOpenChange={setOpen}>
			<DropdownMenuTrigger asChild>
				<button
					type="button"
					aria-label={`Account menu for ${displayName}`}
					className={clsx(
						"gap-1.5 justify-center items-center p-1 pr-1.5 ml-1 rounded-full transition-colors duration-150 ease-snap min-w-8 hover:bg-app-hover data-[state=open]:bg-app-press focus-ring group [@media(pointer:coarse)]:h-10 [@media(pointer:coarse)]:min-w-10",
						onNavigate ? "flex h-10" : "hidden h-8 md:flex",
					)}
				>
					<SignedImageUrl
						image={user.imageUrl}
						name={displayName}
						letterClass="text-xs"
						className="flex-shrink-0 size-6"
					/>
					<span className="ml-0.5 font-medium truncate text-ui text-fg-1 max-w-[160px]">
						{displayName}
					</span>
					<MoreVertical
						aria-hidden
						className="shrink-0 transition-colors duration-150 size-4 text-fg-3 group-hover:text-fg-1 group-data-[state=open]:text-fg-1"
					/>
				</button>
			</DropdownMenuTrigger>
			<DropdownMenuContent
				align={onNavigate ? "start" : "end"}
				onCloseAutoFocus={(event) => {
					if (!hidden || !navTrigger?.current) return;
					event.preventDefault();
					navTrigger.current.focus({ preventScroll: true });
				}}
				sideOffset={6}
				className="w-60 max-h-[var(--radix-dropdown-menu-content-available-height)] overflow-y-auto"
			>
				<div className="flex gap-2.5 items-center px-2 py-2 min-w-0">
					<SignedImageUrl
						image={user.imageUrl}
						name={displayName}
						letterClass="text-xs"
						className="flex-shrink-0 size-7"
					/>
					<div className="flex flex-col min-w-0">
						<span className="font-medium truncate text-ui text-fg-1">
							{displayName}
						</span>
						<span className="truncate text-caption text-fg-2">
							{user.email}
						</span>
					</div>
				</div>
				<DropdownMenuSeparator />
				<MenuRow
					icon={<SettingsGearIcon />}
					href="/dashboard/settings/account"
					onSelect={onNavigate}
				>
					Account settings
				</MenuRow>
				{onNavigate ? (
					<>
						<DropdownMenuSeparator />
						<div className="px-2 pt-1.5 pb-1 text-caption text-fg-3">Theme</div>
						{themeChoices}
					</>
				) : (
					<DropdownMenuSub>
						<DropdownMenuSubTrigger className={MENU_ROW_SIZE}>
							<span className="flex justify-center items-center size-4 shrink-0">
								<ThemeGlyph preference={preference} />
							</span>
							<span className="flex-1 min-w-0 truncate">Theme</span>
							<span className="text-caption text-fg-3">{themeLabel}</span>
						</DropdownMenuSubTrigger>
						<DropdownMenuSubContent sideOffset={6} className="w-40">
							{themeChoices}
						</DropdownMenuSubContent>
					</DropdownMenuSub>
				)}
				<DropdownMenuSeparator />
				{buildEnv.NEXT_PUBLIC_IS_CAP && !user.isPro && (
					<MenuRow
						icon={<ArrowUpIcon />}
						iconClassName="text-amber-11"
						onSelect={() => {
							onNavigate?.();
							setUpgradeModalOpen(true);
						}}
					>
						Upgrade to Pro
					</MenuRow>
				)}
				<MenuRow
					icon={<DownloadIcon />}
					href="https://cap.so/download"
					external
				>
					Download the app
				</MenuRow>
				{buildEnv.NEXT_PUBLIC_IS_CAP === "true" ? (
					<MenuRow
						icon={<MessageCircleMoreIcon />}
						onSelect={() => {
							onNavigate?.();
							openMessenger();
						}}
					>
						Chat support
					</MenuRow>
				) : (
					<MenuRow
						icon={<MessageCircleMoreIcon />}
						href="https://cap.link/discord"
						external
					>
						Chat support
					</MenuRow>
				)}
				{buildEnv.NEXT_PUBLIC_IS_CAP && (
					<MenuRow
						icon={<ReferIcon />}
						iconClassName={
							referClickedState ? undefined : "text-app-accent-text"
						}
						href="/dashboard/refer"
						onSelect={() => {
							onNavigate?.();
							setReferClickedStateHandler(true);
						}}
					>
						Earn 40% referral
					</MenuRow>
				)}
				<DropdownMenuSeparator />
				<MenuRow
					icon={<LogoutIcon />}
					onSelect={() => {
						resetUser();
						signOut();
					}}
				>
					Sign out
				</MenuRow>
			</DropdownMenuContent>
		</DropdownMenu>
	);
};

// Phone rows are 40px tall; desktop rows stay compact.
const MENU_ROW_SIZE = "min-h-10 py-2 lg:min-h-8 lg:py-1.5";

const MenuRow = ({
	icon,
	children,
	href,
	external,
	onSelect,
	iconClassName,
}: {
	icon: AnimatedIconElement;
	children: ReactNode;
	href?: string;
	external?: boolean;
	onSelect?: () => void;
	iconClassName?: string;
}) => {
	const iconRef = useRef<AnimatedIconHandle>(null);
	const body = (
		<>
			<span className="flex justify-center items-center size-4 shrink-0">
				{cloneElement(icon, {
					ref: iconRef,
					className: iconClassName,
					size: 16,
				})}
			</span>
			<span className="flex-1 min-w-0 truncate">{children}</span>
			{external && (
				<>
					<Icon icon={ExternalLink} size={12} className="text-fg-3" />
					<span className="sr-only">, opens in a new tab</span>
				</>
			)}
		</>
	);
	const start = () => iconRef.current?.startAnimation();
	const stop = () => iconRef.current?.stopAnimation();

	if (href) {
		return (
			<DropdownMenuItem
				asChild
				onSelect={onSelect}
				className={MENU_ROW_SIZE}
				onMouseEnter={start}
				onMouseLeave={stop}
			>
				{external ? (
					<a href={href} target="_blank" rel="noopener noreferrer">
						{body}
					</a>
				) : (
					<Link href={href} prefetch={true}>
						{body}
					</Link>
				)}
			</DropdownMenuItem>
		);
	}

	return (
		<DropdownMenuItem
			className={MENU_ROW_SIZE}
			onSelect={onSelect}
			onMouseEnter={start}
			onMouseLeave={stop}
		>
			{body}
		</DropdownMenuItem>
	);
};

const THEME_GLYPHS = { light: Sun, dark: Moon, system: Monitor } as const;

const ThemeGlyph = ({ preference }: { preference: ThemePreference }) => (
	<Icon icon={THEME_GLYPHS[preference]} size={16} />
);

export default Top;
