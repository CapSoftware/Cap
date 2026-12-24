import type { PropsWithChildren } from "react";
import { AppProviders } from "../Layout/AppProviders";
import { MotionFeatures } from "./[videoId]/_components/MotionFeatures";
import { ShareNowProvider } from "./[videoId]/_components/RelativeTime";

export const dynamic = "force-dynamic";

export default function ShareLayout({ children }: PropsWithChildren) {
	return (
		<AppProviders>
			<ShareNowProvider now={Date.now()}>
				<MotionFeatures>{children}</MotionFeatures>
			</ShareNowProvider>
		</AppProviders>
	);
}
