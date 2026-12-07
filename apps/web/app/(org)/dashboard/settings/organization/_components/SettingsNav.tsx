"use client";

import { buildEnv } from "@cap/env";
import clsx from "clsx";
import { motion } from "framer-motion";
import Link from "next/link";
import { usePathname } from "next/navigation";
import { useEffect, useRef } from "react";
import {
	canManageOrganizationBilling,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../../../Contexts";
import { TabSquiggle } from "./doodles";

export function SettingsNav() {
	const pathname = usePathname();
	const activeRef = useRef<HTMLAnchorElement>(null);
	const { activeOrganization, user } = useDashboardContext();
	const role = getEffectiveOrganizationRole({
		userId: user.id,
		ownerId: activeOrganization?.organization.ownerId,
		memberRole: activeOrganization?.members.find(
			(member) => member.userId === user.id,
		)?.role,
	});
	const tabs = [
		{ label: "General", href: "/dashboard/settings/organization" },
		{
			label: "Preferences",
			href: "/dashboard/settings/organization/preferences",
		},
		{
			label: "Integrations",
			href: "/dashboard/settings/organization/integrations",
		},
		{
			label: "Content",
			href: "/dashboard/settings/organization/content",
		},
		{
			label: "Members",
			href: "/dashboard/settings/organization/members",
		},
		...(buildEnv.NEXT_PUBLIC_IS_CAP
			? [
					...(canManageOrganizationBilling(role)
						? [
								{
									label: "Billing",
									href: "/dashboard/settings/organization/billing",
								},
							]
						: []),
					{
						label: "Security and compliance",
						href: "/dashboard/settings/organization/security",
					},
				]
			: []),
	];

	// On narrow screens the strip scrolls; keep the current tab in view.
	// biome-ignore lint/correctness/useExhaustiveDependencies: scroll the active tab into view after each navigation.
	useEffect(() => {
		const link = activeRef.current;
		const strip = link?.closest("nav")?.firstElementChild;
		if (!link || !(strip instanceof HTMLElement)) return;
		if (strip.scrollWidth <= strip.clientWidth) return;
		const linkBox = link.getBoundingClientRect();
		const stripBox = strip.getBoundingClientRect();
		const target =
			strip.scrollLeft +
			linkBox.left -
			stripBox.left -
			(strip.clientWidth - linkBox.width) / 2;
		strip.scrollTo({ left: Math.max(0, target) });
	}, [pathname]);

	return (
		<nav aria-label="Organization settings">
			<div className="flex overflow-x-auto gap-5 items-center px-1 -mx-1 border-b border-app-line custom-scroll [mask-image:linear-gradient(to_right,transparent,#000_12px,#000_calc(100%-24px),transparent)] md:[mask-image:none]">
				{tabs.map((tab) => {
					const isActive = pathname === tab.href;

					return (
						<div key={tab.href} className="relative min-w-fit">
							<Link
								ref={isActive ? activeRef : undefined}
								href={tab.href}
								aria-current={isActive ? "page" : undefined}
								className="flex relative items-center py-3 px-1 -mx-1 rounded-md cursor-pointer outline-none group focus-visible:shadow-[inset_0_0_0_2px_var(--app-accent)]"
							>
								<span
									className={clsx(
										"text-ui whitespace-nowrap transition-colors duration-150 ease-snap",
										isActive
											? "font-medium text-fg-1"
											: "text-fg-2 group-hover:text-fg-1",
									)}
								>
									{tab.label}
								</span>
							</Link>
							{isActive && (
								<motion.div
									layoutId="org-settings-tab"
									className="absolute right-0 bottom-0 w-full"
									transition={{ ease: "easeOut", duration: 0.2 }}
								>
									<TabSquiggle />
								</motion.div>
							)}
						</div>
					);
				})}
			</div>
		</nav>
	);
}
