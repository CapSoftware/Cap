"use client";

import { buildEnv } from "@cap/env";
import Cookies from "js-cookie";
import { redirect, usePathname } from "next/navigation";
import { useCallback, useEffect, useLayoutEffect, useState } from "react";
import { InviteDialog } from "@/app/(org)/dashboard/settings/organization/components/InviteDialog";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { LazyUpgradeModal } from "@/components/LazyUpgradeModal";
import {
	applyBodyTheme,
	clearBodyTheme,
	followSystemTheme,
	readThemePreference,
} from "../app-theme";
import {
	DashboardContext,
	type ITheme,
	type SetThemeOptions,
	type SharedContext,
	ThemeContext,
} from "./DashboardContext";
import type { Spaces } from "./dashboard-data";
import {
	type ThemePreference,
	ThemePreferenceContext,
} from "./theme-preference";

// The context objects and hooks live in `DashboardContext.ts` (so the share
// page can read the context without pulling this file's dialogs); re-exported
// here to keep the dashboard's existing import sites working unchanged.
export { useDashboardContext, useTheme } from "./DashboardContext";
export { type ThemePreference, useThemePreference } from "./theme-preference";

export function DashboardContexts({
	children,
	organizationData,
	activeOrganization,
	spacesData,
	userCapsCount,
	organizationSettings,
	userPreferences,
	anyNewNotifications,
	initialTheme,
	initialSidebarCollapsed,
	referClicked,
	shareableLinkUsage,
	seatRequestOffer,
}: {
	children: React.ReactNode;
	organizationData: SharedContext["organizationData"];
	activeOrganization: SharedContext["activeOrganization"];
	spacesData: SharedContext["spacesData"];
	userCapsCount: SharedContext["userCapsCount"];
	organizationSettings: SharedContext["organizationSettings"];
	userPreferences: SharedContext["userPreferences"];
	anyNewNotifications: boolean;
	initialTheme: ITheme;
	initialSidebarCollapsed: boolean;
	referClicked: boolean;
	shareableLinkUsage: SharedContext["shareableLinkUsage"];
	seatRequestOffer: SharedContext["seatRequestOffer"];
}) {
	const user = useCurrentUser();
	if (!user) redirect("/login");

	const [theme, setTheme] = useState<ITheme>(initialTheme);
	const [themePreference, setThemePreferenceState] =
		useState<ThemePreference>(initialTheme);
	const [sidebarCollapsed, setSidebarCollapsed] = useState(
		initialSidebarCollapsed,
	);
	const [upgradeModalOpen, setUpgradeModalOpen] = useState(false);
	const [inviteDialogOpen, setInviteDialogOpen] = useState(false);
	const [referClickedState, setReferClickedState] = useState(referClicked);
	const pathname = usePathname();

	// Calculate user's spaces (both owned and member of)
	const userSpaces =
		spacesData?.filter((space) =>
			// User might be the space owner or a member of the space in the organization
			activeOrganization?.members.some(
				(member) =>
					member.userId === user.id &&
					member.organizationId === space.organizationId,
			),
		) || null;

	// Spaces shared with the user but not owned by them
	const sharedSpaces =
		spacesData?.filter((space) =>
			activeOrganization?.members.some(
				(member) =>
					member.userId === user.id &&
					member.organizationId === space.organizationId &&
					member.role === "member",
			),
		) || null;

	// Get activeSpace from URL if on a space page
	const [activeSpace, setActiveSpace] = useState<Spaces | null>(null);

	useEffect(() => {
		const spaceIdMatch = pathname.match(/\/dashboard\/spaces\/([^/]+)/);
		const spaceId = spaceIdMatch ? spaceIdMatch[1] : null;

		if (spaceId && spacesData) {
			const space = spacesData.find((space) => space.id === spaceId) || null;
			setActiveSpace(space);
		} else {
			setActiveSpace(null);
		}
	}, [spacesData, pathname]);

	const applyTheme = useCallback((newTheme: ITheme) => {
		setTheme(newTheme);
		applyBodyTheme(newTheme);
	}, []);

	const setThemeHandler = useCallback(
		(newTheme: ITheme, options?: SetThemeOptions) => {
			applyTheme(newTheme);
			if (options?.persist !== false) {
				Cookies.set("theme", newTheme, {
					expires: 365,
				});
				setThemePreferenceState(newTheme);
			}
		},
		[applyTheme],
	);

	const setThemePreference = useCallback(
		(preference: ThemePreference) => {
			if (preference === "system") {
				Cookies.remove("theme");
				setThemePreferenceState("system");
				return;
			}
			setThemeHandler(preference);
		},
		[setThemeHandler],
	);

	useLayoutEffect(() => {
		if (themePreference !== "system") return;
		return followSystemTheme(applyTheme);
	}, [themePreference, applyTheme]);

	useLayoutEffect(() => {
		const preference = readThemePreference();
		setThemePreferenceState(preference);
		if (preference !== "system") applyTheme(preference);
		return clearBodyTheme;
	}, [applyTheme]);

	useEffect(() => {
		if (Cookies.get("sidebarCollapsed")) {
			setSidebarCollapsed(Cookies.get("sidebarCollapsed") === "true");
		}
	}, []);

	const toggleSidebarCollapsed = () => {
		setSidebarCollapsed(!sidebarCollapsed);
		Cookies.set("sidebarCollapsed", !sidebarCollapsed ? "true" : "false", {
			expires: 365,
		});
	};

	const setReferClickedStateHandler = (referClicked: boolean) => {
		setReferClickedState(referClicked);
		Cookies.set("referClicked", referClicked ? "true" : "false", {
			expires: 365,
		});
	};

	return (
		<ThemeContext.Provider value={{ theme, setThemeHandler }}>
			<ThemePreferenceContext.Provider
				value={{
					preference: themePreference,
					setPreference: setThemePreference,
				}}
			>
				<DashboardContext.Provider
					value={{
						organizationData,
						activeOrganization,
						spacesData,
						userCapsCount,
						anyNewNotifications,
						userPreferences,
						organizationSettings,
						userSpaces,
						sharedSpaces,
						activeSpace,
						user,
						toggleSidebarCollapsed,
						sidebarCollapsed,
						upgradeModalOpen,
						setUpgradeModalOpen,
						inviteDialogOpen,
						setInviteDialogOpen,
						referClickedState,
						setReferClickedStateHandler,
						shareableLinkUsage,
						seatRequestOffer,
					}}
				>
					{children}

					<InviteDialog
						isOpen={inviteDialogOpen}
						setIsOpen={setInviteDialogOpen}
					/>

					{buildEnv.NEXT_PUBLIC_IS_CAP && (
						<LazyUpgradeModal
							open={upgradeModalOpen}
							onOpenChange={setUpgradeModalOpen}
						/>
					)}
				</DashboardContext.Provider>
			</ThemePreferenceContext.Provider>
		</ThemeContext.Provider>
	);
}
