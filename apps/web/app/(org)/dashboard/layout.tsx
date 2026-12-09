import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	findPendingOrganizationInviteId,
	readActiveOrganizationId,
} from "@cap/database/organization-pointer";
import { serverEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import { cookies } from "next/headers";
import { redirect } from "next/navigation";
import { AuthContextProvider } from "@/app/Layout/AuthContext";
import { resolveCurrentUser } from "@/app/Layout/current-user";
import { AppSurface } from "@/components/app-ui/app-surface";
import { shouldOfferPasskey } from "@/lib/passkey-prompt";
import { dashboardSeatRequestOffer } from "@/lib/seat-requests";
import { runPromise } from "@/lib/server";
import { getShareableLinkUsage } from "@/lib/shareable-link-quota";
import DashboardInner from "./_components/DashboardInner";
import { DashboardPasteImport } from "./_components/DashboardPasteImport";
import MobileTab from "./_components/MobileTab";
import DesktopNav from "./_components/Navbar/Desktop";
import { PasskeyPrompt } from "./_components/PasskeyPrompt";
import { PastDueBanner } from "./_components/PastDueBanner";
import { DashboardContexts } from "./Contexts";
import { UploadingProvider } from "./caps/UploadingContext";
import {
	getDashboardData,
	type Organization,
	type OrganizationSettings,
	type Spaces,
	type UserPreferences,
} from "./dashboard-data";

export const dynamic = "force-dynamic";

export default async function DashboardLayout({
	children,
}: {
	children: React.ReactNode;
}) {
	const user = await getCurrentUser();
	if (!user) redirect("/login");

	const hasName = Boolean(user.name && user.name.length > 0);
	const pendingInviteIdPromise = findPendingOrganizationInviteId(
		db(),
		user.email,
	);
	const offerPasskeyPromise = shouldOfferPasskey(user);
	const dashboardDataPromise = hasName
		? getDashboardData(user, {
				canCreatePersonalOrganization: async () =>
					!(await pendingInviteIdPromise),
			})
		: null;
	// Fail-open: the meter is informational and must never take the shell down.
	const shareableLinkUsagePromise =
		hasName && !userIsPro(user)
			? getShareableLinkUsage(user.id).catch((error) => {
					console.error("Failed to load shareable link usage", error);
					return null;
				})
			: null;

	const pendingInviteId = await pendingInviteIdPromise;
	if (pendingInviteId) redirect(`/invite/${pendingInviteId}`);

	if (!hasName || !dashboardDataPromise) {
		redirect("/onboarding/welcome");
	}

	let organizationSelect: Organization[] = [];
	let activeOrganizationId: string | null = null;
	let userCapsCount: number | null = 0;
	let organizationSettings: OrganizationSettings | null = null;
	let spacesData: Spaces[] = [];
	let anyNewNotifications = false;
	let userPreferences: UserPreferences;
	try {
		const dashboardData = await dashboardDataPromise;
		organizationSelect = dashboardData.organizationSelect;
		activeOrganizationId = dashboardData.activeOrganizationId;
		userCapsCount = dashboardData.userCapsCount;
		organizationSettings = dashboardData.organizationSettings;
		userPreferences = dashboardData.userPreferences?.preferences || null;
		spacesData = dashboardData.spacesData;
		anyNewNotifications = dashboardData.anyNewNotifications;
	} catch (error) {
		console.error("Failed to load dashboard data", error);
		organizationSelect = [];
		userCapsCount = 0;
		organizationSettings = null;
		spacesData = [];
		anyNewNotifications = false;
		userPreferences = null;
	}

	// The current user is cached for this request, so pages rendered with this
	// layout would still read the organization the dashboard just moved off.
	// Reloading once makes them read the stored one.
	if (
		activeOrganizationId &&
		activeOrganizationId !== user.activeOrganizationId &&
		(await readActiveOrganizationId(db(), user.id)) === activeOrganizationId
	) {
		redirect("/dashboard/caps");
	}

	const shareableLinkUsage = await shareableLinkUsagePromise;
	const offerPasskey = await offerPasskeyPromise;

	let activeOrganization = organizationSelect.find(
		(organization) =>
			organization.organization.id ===
			(activeOrganizationId ?? user.activeOrganizationId),
	);

	if (!activeOrganization && organizationSelect.length > 0) {
		activeOrganization = organizationSelect[0];
	}

	const seatRequestOffer = await dashboardSeatRequestOffer(
		user,
		activeOrganization,
	).catch((error) => {
		console.error("Failed to load seat request offer", error);
		return null;
	});

	const showPastDueBanner =
		serverEnv().CAP_PAYMENT_RECOVERY &&
		user.stripeSubscriptionStatus === "past_due" &&
		Boolean(user.stripeCustomerId);

	const theme = (await cookies()).get("theme")?.value ?? "light";
	const sidebar = (await cookies()).get("sidebarCollapsed")?.value ?? "false";
	const referClicked = (await cookies()).get("referClicked")?.value ?? "false";

	return (
		<AuthContextProvider user={runPromise(resolveCurrentUser)}>
			<UploadingProvider>
				<DashboardContexts
					organizationSettings={organizationSettings}
					userCapsCount={userCapsCount}
					organizationData={organizationSelect}
					activeOrganization={activeOrganization || null}
					spacesData={spacesData}
					initialTheme={theme as "light" | "dark"}
					initialSidebarCollapsed={sidebar === "true"}
					anyNewNotifications={anyNewNotifications}
					userPreferences={userPreferences}
					referClicked={referClicked === "true"}
					shareableLinkUsage={shareableLinkUsage}
					seatRequestOffer={seatRequestOffer}
				>
					<DashboardPasteImport />
					{offerPasskey && <PasskeyPrompt />}
					<div
						className="flex flex-col w-screen h-[100dvh] min-h-[100dvh] md:flex-row dashboard-chrome"
						data-app-surface=""
					>
						<a
							href="#dashboard-main"
							className="sr-only focus:not-sr-only focus:fixed focus:left-3 focus:top-3 focus:z-[600] focus:inline-flex focus:items-center focus:h-8 focus:px-3 focus:rounded-lg focus:bg-app-raised focus:font-medium focus:text-ui focus:text-fg-1 focus:shadow-app-pop focus-ring"
						>
							Skip to content
						</a>
						<AppSurface />
						<DesktopNav />
						<div className="flex flex-1 min-w-0 min-h-0">
							<DashboardInner
								notice={showPastDueBanner ? <PastDueBanner /> : null}
							>
								{children}
							</DashboardInner>
						</div>
						<div className="shrink-0 md:hidden">
							<MobileTab />
						</div>
					</div>
				</DashboardContexts>
			</UploadingProvider>
		</AuthContextProvider>
	);
}
