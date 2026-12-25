import type { PropsWithChildren } from "react";
import { PublicPageProviders } from "../Layout/PublicPageProviders";
import { MotionFeatures } from "../s/[videoId]/_components/MotionFeatures";

export default function EmbedLayout({ children }: PropsWithChildren) {
	return (
		<PublicPageProviders>
			<MotionFeatures>{children}</MotionFeatures>
		</PublicPageProviders>
	);
}
