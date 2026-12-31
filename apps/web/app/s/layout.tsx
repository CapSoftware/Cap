import { type PropsWithChildren, Suspense } from "react";
import { AppContexts } from "../Layout/AppContexts";
import { AfterPlayable } from "./[videoId]/_components/AfterPlayable";
import { ShareNowProvider } from "./[videoId]/_components/RelativeTime";

export const dynamic = "force-dynamic";

export default function ShareLayout({ children }: PropsWithChildren) {
	return (
		<AppContexts
			toaster={
				<Suspense>
					<AfterPlayable />
				</Suspense>
			}
		>
			<ShareNowProvider now={Date.now()}>{children}</ShareNowProvider>
		</AppContexts>
	);
}
