import type { PropsWithChildren } from "react";
import { AppProviders } from "../Layout/AppProviders";
import { ShareNowProvider } from "./[videoId]/_components/RelativeTime";

export const dynamic = "force-dynamic";

// Share pages are always light, whatever the viewer's app theme: a shared Cap
// is a stage for someone else's recording, so it never takes `.dark`.
export default function ShareLayout({ children }: PropsWithChildren) {
	return (
		<AppProviders>
			<ShareNowProvider now={Date.now()}>{children}</ShareNowProvider>
		</AppProviders>
	);
}
