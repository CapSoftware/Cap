"use client";

import { buildEnv } from "@cap/env";
import clsx from "clsx";
import { motion } from "framer-motion";
import Link from "next/link";
import { usePathname } from "next/navigation";
import { useLayoutEffect, useRef } from "react";
import {
	canManageOrganizationBilling,
	getEffectiveOrganizationRole,
} from "@/lib/permissions/roles";
import { useDashboardContext } from "../../../Contexts";
import { TabSquiggle } from "./doodles";

export function SettingsNav() {
	const pathname = usePathname();
	const stripRef = useRef<HTMLDivElement>(null);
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

	const activeIndex = tabs.findIndex((tab) => tab.href === pathname);

	useLayoutEffect(() => {
		const strip = stripRef.current;
		const track = strip?.firstElementChild;
		if (!strip || !track) return;

		const syncFades = () => {
			const remaining = strip.scrollWidth - strip.clientWidth;
			strip.toggleAttribute(
				"data-fade-left",
				remaining > 1 && strip.scrollLeft > 1,
			);
			strip.toggleAttribute(
				"data-fade-right",
				remaining > 1 && strip.scrollLeft < remaining - 1,
			);
		};

		const revealActiveTab = () => {
			const tab = track.children[activeIndex];
			if (tab && strip.scrollWidth > strip.clientWidth) {
				const tabBox = tab.getBoundingClientRect();
				const stripBox = strip.getBoundingClientRect();
				strip.scrollLeft +=
					tabBox.left - stripBox.left - (strip.clientWidth - tabBox.width) / 2;
			}
			syncFades();
		};

		revealActiveTab();
		const observer = new ResizeObserver(revealActiveTab);
		observer.observe(strip);
		observer.observe(track);
		strip.addEventListener("scroll", syncFades, { passive: true });
		return () => {
			observer.disconnect();
			strip.removeEventListener("scroll", syncFades);
		};
	}, [activeIndex]);

	return (
		<nav aria-label="Organization settings">
			<div
				ref={stripRef}
				className="overflow-x-auto px-1 -mx-1 border-b border-app-line hide-scroll scroll-px-4 data-[fade-left]:[--fade-left:transparent] data-[fade-right]:[--fade-right:transparent] [mask-image:linear-gradient(to_right,var(--fade-left,#000),#000_16px,#000_calc(100%-16px),var(--fade-right,#000))]"
			>
				<div className="flex gap-5 items-center w-max">
					{tabs.map((tab, index) => {
						const isActive = index === activeIndex;

						return (
							<div key={tab.href} className="relative min-w-fit">
								<Link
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
			</div>
		</nav>
	);
}
