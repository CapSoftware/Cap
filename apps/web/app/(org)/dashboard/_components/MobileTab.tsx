"use client";

import { buildEnv } from "@cap/env";
import { Popover, PopoverContent, PopoverTrigger } from "@cap/ui";
import clsx from "clsx";
import { ChevronDown } from "lucide-react";
import Link from "next/link";
import { usePathname } from "next/navigation";
import { useState } from "react";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { canUseInfra } from "@/lib/infra-access";
import {
	loomImportDestinationFromPathname,
	loomImportPageHref,
} from "@/lib/loom-import-destination";
import {
	canViewOrganizationSettings,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../Contexts";
import { CapIcon, CodeIcon, SettingsGearIcon } from "./AnimatedIcons";
import { NewCapMenu } from "./Navbar/NewCapMenu";
import {
	NewOrganizationDialog,
	OrganizationSwitcherList,
} from "./Navbar/OrganizationSwitcher";
import { SpacesIcon } from "./spaces-icon";

const TAB_ICON_SIZE = 20;

const Tabs = [
	{
		icon: <SpacesIcon size={TAB_ICON_SIZE} strokeWidth={1.75} />,
		href: "/dashboard/spaces/browse",
		label: "Spaces",
		match: ["/dashboard/spaces"],
	},
	{
		icon: <CapIcon size={TAB_ICON_SIZE} />,
		href: "/dashboard/caps",
		label: "My Caps",
		match: ["/dashboard/caps", "/dashboard/folder"],
	},
	{
		icon: <SettingsGearIcon size={TAB_ICON_SIZE} />,
		href: "/dashboard/settings/organization",
		label: "Settings",
		match: ["/dashboard/settings"],
		adminOnly: true,
	},
	{
		icon: <CodeIcon size={TAB_ICON_SIZE} />,
		href: "/dashboard/infra",
		label: "Infra",
		match: ["/dashboard/infra"],
		infraOnly: true,
	},
];

const MobileTab = () => {
	const [open, setOpen] = useState(false);
	const [newOrgOpen, setNewOrgOpen] = useState(false);
	const pathname = usePathname();
	const { activeOrganization: activeOrg, user } = useDashboardContext();
	const currentMember = activeOrg?.members.find(
		(member) => member.userId === user.id,
	);
	const currentRole = getEffectiveOrganizationRole({
		userId: user.id,
		ownerId: activeOrg?.organization.ownerId,
		memberRole: currentMember?.role,
	});
	const canViewSettings = canViewOrganizationSettings(currentRole);
	const showInfra =
		buildEnv.NEXT_PUBLIC_IS_CAP === "true" &&
		canUseInfra(user.email) &&
		activeOrg?.organization.ownerId === user.id;
	const organizationName =
		activeOrg?.organization.name ?? "No organization found";

	return (
		<div className="flex sticky bottom-0 z-50 flex-1 gap-2 justify-between items-center px-3 pb-[env(safe-area-inset-bottom)] w-screen h-[calc(64px+env(safe-area-inset-bottom))] border-t min-[360px]:px-4 md:hidden border-app-line bg-app-surface">
			<div className="flex-1 min-w-0 max-[429px]:flex-none">
				<Popover open={open} onOpenChange={setOpen}>
					<PopoverTrigger asChild>
						<button
							type="button"
							aria-label={`Switch organization, current: ${organizationName}`}
							className="flex gap-2 items-center pr-2.5 pl-1.5 w-auto max-w-[45vw] h-10 rounded-full border transition-colors duration-150 group border-app-line bg-app-surface shadow-app-xs hover:bg-app-hover focus-ring max-[429px]:pr-1.5"
						>
							<SignedImageUrl
								image={activeOrg?.organization.iconUrl}
								name={organizationName}
								letterClass="text-caption"
								className="relative flex-shrink-0 size-6"
							/>
							<span className="flex-1 min-w-0 font-medium text-left truncate text-ui text-fg-1 max-[429px]:sr-only">
								{activeOrg?.organization.name}
							</span>
							<Icon
								icon={ChevronDown}
								size={16}
								className="shrink-0 transition-transform duration-150 text-fg-3 group-data-[state=open]:rotate-180 motion-reduce:transition-none max-[429px]:hidden"
							/>
						</button>
					</PopoverTrigger>
					<PopoverContent
						side="top"
						align="start"
						sideOffset={8}
						collisionPadding={16}
						className="p-0 w-[min(300px,calc(100vw-2rem))] z-[120]"
					>
						<OrganizationSwitcherList
							onDone={() => setOpen(false)}
							onCreate={() => {
								setOpen(false);
								setNewOrgOpen(true);
							}}
						/>
					</PopoverContent>
				</Popover>
			</div>
			<nav
				aria-label="Dashboard"
				className="flex gap-0.5 items-center h-full shrink-0"
			>
				<NewCapMenu
					collapsed
					variant="tabbar"
					importHref={loomImportPageHref(
						loomImportDestinationFromPathname(pathname),
					)}
				/>
				{Tabs.filter((i) => !i.adminOnly || canViewSettings)
					.filter((i) => !i.infraOnly || showInfra)
					.map((tab) => {
						const isActive = tab.match.some((prefix) =>
							pathname?.startsWith(prefix),
						);
						return (
							<Link
								href={tab.href}
								key={tab.href}
								aria-current={isActive ? "page" : undefined}
								prefetch={tab.infraOnly ? false : undefined}
								className={clsx(
									"flex flex-col gap-0.5 justify-center items-center w-12 h-12 rounded-lg transition-colors duration-150 min-[360px]:w-14 focus-ring",
									isActive
										? "dashboard-nav-active dashboard-nav-current"
										: "text-fg-2 hover:bg-app-hover hover:text-fg-1",
								)}
							>
								<span
									aria-hidden
									className="flex justify-center items-center size-5"
								>
									{tab.icon}
								</span>
								<span className="max-w-full truncate text-micro">
									{tab.label}
								</span>
							</Link>
						);
					})}
			</nav>
			<NewOrganizationDialog open={newOrgOpen} onOpenChange={setNewOrgOpen} />
		</div>
	);
};

export default MobileTab;
