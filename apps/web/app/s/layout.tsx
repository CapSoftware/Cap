import { buildEnv, serverEnv } from "@cap/env";
import { STRIPE_PLAN_IDS } from "@cap/utils";
import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import { cookies } from "next/headers";
import type { PropsWithChildren } from "react";
import { Suspense } from "react";
import { inAppCheckoutKey } from "@/lib/checkout/enabled";
import { runPromise } from "@/lib/server";
import { PublicEnvContext } from "@/utils/public-env";
import { AnalyticsIdentify } from "../Layout/AnalyticsIdentify";
import { AuthContextProvider } from "../Layout/AuthContext";
import { resolveCurrentUser } from "../Layout/current-user";
import { DeferredSonnerToaster } from "../Layout/DeferredSonnerToaster";
import { PurchaseTracker } from "../Layout/PurchaseTracker";
import { QueryProvider } from "../Layout/QueryProvider";
import { StripeContextProvider } from "../Layout/StripeContext";
import { ShareNowProvider } from "./[videoId]/_components/RelativeTime";

export const dynamic = "force-dynamic";

export default async function ShareLayout({ children }: PropsWithChildren) {
	const plans =
		serverEnv().VERCEL_ENV === "production"
			? STRIPE_PLAN_IDS.production
			: STRIPE_PLAN_IDS.development;
	const hasSessionCookie = (await cookies()).has("next-auth.session-token");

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
						<QueryProvider>
							<DeferredSonnerToaster />
							<ShareNowProvider now={Date.now()}>{children}</ShareNowProvider>
							{hasSessionCookie ? (
								<>
									<AnalyticsIdentify />
									<Suspense fallback={null}>
										<PurchaseTracker />
									</Suspense>
								</>
							) : null}
						</QueryProvider>
					</PublicEnvContext>
				</StripeContextProvider>
			</AuthContextProvider>
		</TooltipPrimitive.Provider>
	);
}
