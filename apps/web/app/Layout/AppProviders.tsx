import { buildEnv, serverEnv } from "@cap/env";
import { STRIPE_PLAN_IDS } from "@cap/utils";
import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import { type PropsWithChildren, Suspense } from "react";
import { SonnerToaster } from "@/components/SonnerToastProvider";
import { inAppCheckoutKey } from "@/lib/checkout/enabled";
import { runPromise } from "@/lib/server";
import { PublicEnvContext } from "@/utils/public-env";
import { AnalyticsIdentify } from "./AnalyticsIdentify";
import { AuthContextProvider } from "./AuthContext";
import { resolveCurrentUser } from "./current-user";
import { PurchaseTracker } from "./PurchaseTracker";
import { ReactQueryProvider, SessionProvider } from "./providers";
import { ReducedMotionConfig } from "./ReducedMotionConfig";
import { StripeContextProvider } from "./StripeContext";

export async function AppProviders({ children }: PropsWithChildren) {
	const plans =
		serverEnv().VERCEL_ENV === "production"
			? STRIPE_PLAN_IDS.production
			: STRIPE_PLAN_IDS.development;

	return (
		<TooltipPrimitive.Provider delayDuration={400} skipDelayDuration={300}>
			<ReducedMotionConfig>
				<AuthContextProvider user={runPromise(resolveCurrentUser)}>
					<SessionProvider>
						<StripeContextProvider
							plans={plans}
							checkoutKey={inAppCheckoutKey()}
						>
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
									<SonnerToaster />
									{children}
									<AnalyticsIdentify />
									<Suspense fallback={null}>
										<PurchaseTracker />
									</Suspense>
								</ReactQueryProvider>
							</PublicEnvContext>
						</StripeContextProvider>
					</SessionProvider>
				</AuthContextProvider>
			</ReducedMotionConfig>
		</TooltipPrimitive.Provider>
	);
}
