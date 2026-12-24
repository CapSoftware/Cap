import { buildEnv, serverEnv } from "@cap/env";
import { STRIPE_PLAN_IDS } from "@cap/utils";
import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import { type PropsWithChildren, type ReactNode, Suspense } from "react";
import { inAppCheckoutKey } from "@/lib/checkout/enabled";
import { runPromise } from "@/lib/server";
import { PublicEnvContext } from "@/utils/public-env";
import { AnalyticsIdentify } from "./AnalyticsIdentify";
import { AuthContextProvider } from "./AuthContext";
import { resolveCurrentUser } from "./current-user";
import { PurchaseTracker } from "./PurchaseTracker";
import { ReactQueryProvider } from "./ReactQueryProvider";
import { StripeContextProvider } from "./StripeContext";

/** Everything `AppProviders` gives a page, with the toaster left to the caller. */
export async function AppContexts({
	children,
	toaster,
}: PropsWithChildren<{ toaster: ReactNode }>) {
	const plans =
		serverEnv().VERCEL_ENV === "production"
			? STRIPE_PLAN_IDS.production
			: STRIPE_PLAN_IDS.development;

	return (
		<TooltipPrimitive.Provider>
			<AuthContextProvider user={runPromise(resolveCurrentUser)}>
				<StripeContextProvider plans={plans} checkoutKey={inAppCheckoutKey()}>
					<PublicEnvContext
						value={{
							webUrl: buildEnv.NEXT_PUBLIC_WEB_URL,
							workosAuthAvailable: !!serverEnv().WORKOS_CLIENT_ID,
							googleAuthAvailable: !!serverEnv().GOOGLE_CLIENT_ID,
							googleOneTapClientId:
								(serverEnv().GOOGLE_CLIENT_SECRET &&
									serverEnv().GOOGLE_CLIENT_ID) ||
								null,
							oidcAuthAvailable: !!(
								serverEnv().OIDC_ISSUER &&
								serverEnv().OIDC_CLIENT_ID &&
								serverEnv().OIDC_CLIENT_SECRET
							),
							oidcName: serverEnv().OIDC_NAME || "SSO",
						}}
					>
						<ReactQueryProvider>
							{toaster}
							{children}
							<AnalyticsIdentify />
							<Suspense fallback={null}>
								<PurchaseTracker />
							</Suspense>
						</ReactQueryProvider>
					</PublicEnvContext>
				</StripeContextProvider>
			</AuthContextProvider>
		</TooltipPrimitive.Provider>
	);
}
