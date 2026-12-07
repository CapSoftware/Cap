"use client";
import { buildEnv } from "@cap/env";
import { Popover, PopoverContent, PopoverTrigger } from "@cap/ui";
import clsx from "clsx";
import { motion } from "framer-motion";
import { ArrowUpRight, ChevronsUpDown, Gift } from "lucide-react";
import Link from "next/link";
import { usePathname } from "next/navigation";
import {
	cloneElement,
	type RefObject,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { Tooltip } from "@/components/Tooltip";
import { UsageButton } from "@/components/UsageButton";
import { canUseInfra } from "@/lib/infra-access";
import { INFRA_BASE_PATH } from "@/lib/infra-routes";
import {
	loomImportDestinationFromPathname,
	loomImportPageHref,
} from "@/lib/loom-import-destination";
import { MESSENGER_ADMIN_EMAIL } from "@/lib/messenger/constants";
import {
	canViewOrganizationSettings,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../../Contexts";
import {
	CapIcon,
	ChartLineIcon,
	CodeIcon,
	CogIcon,
	ImportIcon,
} from "../AnimatedIcons";
import type { CogIconHandle } from "../AnimatedIcons/Cog";
import { InviteCard } from "./InviteCard";
import { NavPendingMark } from "./NavPendingMark";
import { NewCapMenu } from "./NewCapMenu";
import {
	NewOrganizationDialog,
	OrganizationSwitcherList,
} from "./OrganizationSwitcher";
import SpacesList from "./SpacesList";

interface Props {
	toggleMobileNav?: () => void;
}

// The sidebar column clips its overflow, so keyboard focus is drawn inside the
// row rather than as an offset outline.
export const sidebarRowFocus =
	"outline-none focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]";

const AdminNavItems = ({ toggleMobileNav }: Props) => {
	const pathname = usePathname();
	const [open, setOpen] = useState(false);
	const { user, sidebarCollapsed, userCapsCount } = useDashboardContext();

	const showDeveloperDashboard =
		buildEnv.NEXT_PUBLIC_IS_CAP === "true" && canUseInfra(user.email);
	const showMigrationQueue =
		buildEnv.NEXT_PUBLIC_IS_CAP &&
		user.email.toLowerCase() === MESSENGER_ADMIN_EMAIL;

	const manageNavigation = [
		{
			name: "My Caps",
			href: `/dashboard/caps`,
			extraText: userCapsCount,
			icon: <CapIcon />,
			subNav: [],
		},
		{
			name: "Analytics",
			href: `/dashboard/analytics`,
			matchChildren: true,
			icon: <ChartLineIcon />,
			subNav: [],
		},
		{
			name: "Organization settings",
			href: `/dashboard/settings/organization`,
			adminOnly: true,
			matchChildren: true,
			icon: <CogIcon />,
			subNav: [],
		},
		...(showDeveloperDashboard
			? [
					{
						name: "Infra",
						href: "/dashboard/infra",
						ownerOnly: true,
						matchChildren: true,
						opensConsole: true,
						icon: <CodeIcon />,
						subNav: [] as { name: string; href: string }[],
					},
				]
			: []),
		...(showMigrationQueue
			? [
					{
						name: "Migration Queue",
						href: "/dashboard/admin/loom-migrations",
						icon: <ImportIcon />,
						subNav: [],
					},
				]
			: []),
	];

	const [dialogOpen, setDialogOpen] = useState(false);
	const { activeOrganization: activeOrg } = useDashboardContext();
	const isOwner = activeOrg?.organization.ownerId === user.id;
	const currentMember = activeOrg?.members.find(
		(member) => member.userId === user.id,
	);
	const currentRole = getEffectiveOrganizationRole({
		userId: user.id,
		ownerId: activeOrg?.organization.ownerId,
		memberRole: currentMember?.role,
	});
	const canViewSettings = canViewOrganizationSettings(currentRole);
	const organizationName =
		activeOrg?.organization.name ?? "No organization found";

	const scrollRef = useRef<HTMLDivElement>(null);
	const contentRef = useRef<HTMLDivElement>(null);
	const [canScrollUp, setCanScrollUp] = useState(false);
	const [canScrollDown, setCanScrollDown] = useState(false);

	const updateScrollFades = useCallback(() => {
		const el = scrollRef.current;
		if (!el) return;
		const maxScroll = el.scrollHeight - el.clientHeight;
		setCanScrollUp(el.scrollTop > 1);
		setCanScrollDown(el.scrollTop < maxScroll - 1);
	}, []);

	useEffect(() => {
		const el = scrollRef.current;
		if (!el) return;
		updateScrollFades();
		const observer = new ResizeObserver(() => updateScrollFades());
		observer.observe(el);
		if (contentRef.current) observer.observe(contentRef.current);
		return () => observer.disconnect();
	}, [updateScrollFades]);

	const scrollFadeMask = useMemo(() => {
		const top = canScrollUp ? "transparent" : "#000";
		const bottom = canScrollDown ? "transparent" : "#000";
		return `linear-gradient(to bottom, ${top} 0, #000 20px, #000 calc(100% - 44px), ${bottom} 100%)`;
	}, [canScrollUp, canScrollDown]);

	const isPathActive = (path: string, matchChildren: boolean = false) => {
		const basePath = path.split("?")[0] ?? path;
		if (matchChildren) {
			return pathname === basePath || pathname.startsWith(`${basePath}/`);
		}

		return pathname === basePath;
	};

	return (
		<>
			<div className="flex flex-col flex-1 w-full min-h-0">
				<div className="shrink-0">
					<Popover open={open} onOpenChange={setOpen}>
						<Tooltip
							disable={open || !sidebarCollapsed}
							position="right"
							content={organizationName}
						>
							<PopoverTrigger asChild>
								<button
									type="button"
									suppressHydrationWarning
									aria-label={`Switch organization, current: ${organizationName}`}
									className={clsx(
										"flex items-center rounded-lg transition-colors duration-150 ease-snap dashboard-nav-hover data-[state=open]:bg-app-press",
										sidebarRowFocus,
										sidebarCollapsed
											? "justify-center mx-auto size-8"
											: "gap-2.5 px-2 w-full h-8",
									)}
								>
									<span
										className={clsx(
											"flex justify-center items-center shrink-0",
											sidebarCollapsed ? "size-6" : "size-5",
										)}
									>
										<SignedImageUrl
											image={activeOrg?.organization.iconUrl}
											name={organizationName}
											letterClass={
												sidebarCollapsed ? "text-caption" : "text-micro"
											}
											className={clsx(
												"relative flex-shrink-0",
												sidebarCollapsed ? "size-6" : "size-5",
											)}
										/>
									</span>
									{!sidebarCollapsed && (
										// pr-7 keeps the chevron clear of the collapse toggle that
										// sits over this row's right edge.
										<span className="flex flex-1 gap-1 items-center pr-7 min-w-0">
											<span
												title={activeOrg?.organization.name}
												className="min-w-0 font-medium text-left truncate text-ui text-fg-1"
											>
												{organizationName}
											</span>
											<Icon
												icon={ChevronsUpDown}
												size={14}
												className="shrink-0 text-fg-3"
											/>
										</span>
									)}
								</button>
							</PopoverTrigger>
						</Tooltip>
						<PopoverContent
							align="start"
							side={sidebarCollapsed ? "right" : "bottom"}
							collisionPadding={16}
							className="p-0 w-[300px] z-[120]"
						>
							<OrganizationSwitcherList
								onDone={() => setOpen(false)}
								onCreate={() => {
									setOpen(false);
									setDialogOpen(true);
								}}
							/>
						</PopoverContent>
					</Popover>
					<NewCapMenu
						collapsed={sidebarCollapsed}
						importHref={loomImportPageHref(
							loomImportDestinationFromPathname(pathname),
						)}
						onNavigate={toggleMobileNav}
					/>
				</div>
				<nav
					className="flex flex-col flex-1 w-full min-h-0"
					aria-label="Sidebar"
				>
					<div
						ref={scrollRef}
						onScroll={updateScrollFades}
						className="overflow-y-auto flex-1 min-h-0"
						style={{
							scrollbarWidth: "none",
							msOverflowStyle: "none",
							maskImage: scrollFadeMask,
							WebkitMaskImage: scrollFadeMask,
						}}
					>
						<div ref={contentRef} className="pt-3">
							{/* biome-ignore lint/a11y/useSemanticElements: Safari VoiceOver drops list semantics from unstyled lists. */}
							<ul
								// biome-ignore lint/a11y/noRedundantRoles: Safari VoiceOver drops list semantics from unstyled lists.
								role="list"
								className={clsx(
									"flex flex-col",
									sidebarCollapsed && "items-center",
								)}
							>
								{manageNavigation
									.filter((item) => !item.ownerOnly || isOwner)
									.filter((item) => !item.adminOnly || canViewSettings)
									.map((item) => (
										<li
											key={item.name}
											className="flex relative justify-center items-center mb-px w-full"
										>
											{isPathActive(item.href, item.matchChildren ?? false) && (
												<motion.div
													animate={{
														width: sidebarCollapsed ? 32 : "100%",
													}}
													transition={{
														layout: {
															type: "tween",
															duration: 0.15,
														},
														width: {
															type: "tween",
															duration: 0.05,
														},
													}}
													layoutId="navlinks"
													className="absolute w-full h-8 rounded-lg pointer-events-none dashboard-nav-active"
												/>
											)}

											<NavItem
												name={item.name}
												href={item.href}
												icon={item.icon}
												sidebarCollapsed={sidebarCollapsed}
												toggleMobileNav={toggleMobileNav}
												isPathActive={isPathActive}
												extraText={item.extraText}
												matchChildren={item.matchChildren ?? false}
												opensConsole={item.opensConsole ?? false}
											/>
										</li>
									))}
							</ul>

							<SpacesList toggleMobileNav={() => toggleMobileNav?.()} />
						</div>
					</div>
					<div className="pt-2 pb-3 w-full shrink-0">
						<InviteCard />
						<UsageButton
							toggleMobileNav={() => toggleMobileNav?.()}
							subscribed={user.isPro}
						/>
						{buildEnv.NEXT_PUBLIC_IS_CAP && (
							<Tooltip
								disable={!sidebarCollapsed}
								position="right"
								content="Earn 40% referral"
							>
								<Link
									href="/dashboard/refer"
									aria-current={
										isPathActive("/dashboard/refer") ? "page" : undefined
									}
									className={clsx(
										"flex relative isolate items-center mt-1 rounded-lg transition-colors duration-150 text-ui text-fg-2 hover:text-fg-1 dashboard-nav-hover",
										sidebarRowFocus,
										sidebarCollapsed
											? "justify-center mx-auto size-8"
											: "gap-2.5 px-2 w-full h-8",
									)}
								>
									<span className="flex justify-center items-center size-5 shrink-0">
										<Icon icon={Gift} size={16} className="text-fg-3" />
									</span>
									<span className={sidebarCollapsed ? "sr-only" : "truncate"}>
										Earn 40% referral
									</span>
									<NavPendingMark spinner={!sidebarCollapsed} />
								</Link>
							</Tooltip>
						)}
					</div>
				</nav>
			</div>
			<NewOrganizationDialog open={dialogOpen} onOpenChange={setDialogOpen} />
		</>
	);
};

const NavItem = ({
	name,
	href,
	icon,
	sidebarCollapsed,
	toggleMobileNav,
	isPathActive,
	matchChildren,
	extraText,
	opensConsole = false,
}: {
	name: string;
	href: string;
	icon: React.ReactElement<{
		ref: RefObject<CogIconHandle | null>;
		className: string;
		size: number;
	}>;
	sidebarCollapsed: boolean;
	toggleMobileNav?: () => void;
	isPathActive: (path: string, matchChildren: boolean) => boolean;
	extraText: number | null | undefined;
	matchChildren: boolean;
	/** Marks a link that leaves for the separate console. */
	opensConsole?: boolean;
}) => {
	const iconRef = useRef<CogIconHandle>(null);
	const active = isPathActive(href, matchChildren);
	const showCount =
		extraText !== null && extraText !== undefined && !sidebarCollapsed;
	return (
		<Tooltip disable={!sidebarCollapsed} content={name} position="right">
			<Link
				href={href}
				onClick={() => toggleMobileNav?.()}
				onMouseEnter={() => {
					iconRef.current?.startAnimation();
				}}
				onMouseLeave={() => {
					iconRef.current?.stopAnimation();
				}}
				prefetch={href !== INFRA_BASE_PATH}
				aria-current={active ? "page" : undefined}
				className={clsx(
					"flex relative isolate items-center rounded-lg transition-colors duration-150 text-ui",
					sidebarRowFocus,
					sidebarCollapsed
						? "justify-center size-8"
						: "gap-2.5 px-2 w-full h-8",
					active
						? "font-medium text-fg-1"
						: "text-fg-2 hover:text-fg-1 dashboard-nav-hover",
				)}
			>
				<span className="flex justify-center items-center size-5 shrink-0">
					{cloneElement(icon, {
						ref: iconRef,
						className: active ? "text-fg-1" : "text-fg-3",
						size: sidebarCollapsed ? 17 : 15,
					})}
				</span>
				<span className={sidebarCollapsed ? "sr-only" : "truncate"}>
					{name}
				</span>
				<NavPendingMark
					spinner={!sidebarCollapsed}
					trailing={
						showCount ? (
							<span className="font-normal tabular-nums text-caption text-fg-3">
								{extraText.toLocaleString("en-US")}
							</span>
						) : opensConsole && !sidebarCollapsed ? (
							<Icon icon={ArrowUpRight} size={12} className="text-fg-3" />
						) : undefined
					}
				/>
			</Link>
		</Tooltip>
	);
};

export default AdminNavItems;
