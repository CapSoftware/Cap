import type { PropsWithChildren } from "react";
import { SonnerToaster } from "@/components/SonnerToastProvider";
import { AppContexts } from "./AppContexts";
import { SessionProvider } from "./providers";

export function AppProviders({ children }: PropsWithChildren) {
	return (
		<SessionProvider>
			<AppContexts toaster={<SonnerToaster />}>{children}</AppContexts>
		</SessionProvider>
	);
}
