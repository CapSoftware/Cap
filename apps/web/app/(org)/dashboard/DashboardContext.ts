"use client";

import { createContext, useContext } from "react";
import type { CurrentUser } from "@/app/Layout/AuthContext";
import type { CapKindCounts } from "@/lib/cap-kind";
import type { SeatRequestOffer } from "@/lib/seat-request-state";
import type {
	Organization,
	OrganizationSettings,
	Spaces,
	UserPreferences,
} from "./dashboard-data";

/**
 * The context objects and hooks, split from `Contexts.tsx` so consumers
 * outside the dashboard (the share page header reads it for shared spaces)
 * don't drag the provider's dialog imports — InviteDialog, UpgradeModal and
 * its Rive runtime — into their bundle.
 */

export type SharedContext = {
	organizationData: Organization[] | null;
	activeOrganization: Organization | null;
	organizationSettings: OrganizationSettings | null;
	spacesData: Spaces[] | null;
	userSpaces: Spaces[] | null;
	sharedSpaces: Spaces[] | null;
	activeSpace: Spaces | null;
	user: CurrentUser;
	userCapsCount: number | null;
	userCapKindCounts: CapKindCounts | null;
	toggleSidebarCollapsed: () => void;
	anyNewNotifications: boolean;
	userPreferences: UserPreferences;
	sidebarCollapsed: boolean;
	upgradeModalOpen: boolean;
	setUpgradeModalOpen: (open: boolean) => void;
	inviteDialogOpen: boolean;
	setInviteDialogOpen: (open: boolean) => void;
	referClickedState: boolean;
	setReferClickedStateHandler: (referClicked: boolean) => void;
	shareableLinkUsage: { used: number; limit: number } | null;
	seatRequestOffer: SeatRequestOffer | null;
};

export type ITheme = "light" | "dark";
export type SetThemeOptions = {
	persist?: boolean;
};

export const DashboardContext = createContext<SharedContext>(
	{} as SharedContext,
);

export const ThemeContext = createContext<{
	theme: ITheme;
	setThemeHandler: (newTheme: ITheme, options?: SetThemeOptions) => void;
}>({
	theme: "light",
	setThemeHandler: () => {},
});

export const useTheme = () => useContext(ThemeContext);

export const useDashboardContext = () => useContext(DashboardContext);
