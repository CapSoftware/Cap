import { getCurrentUser } from "@cap/database/auth/session";
import type { Metadata } from "next";
import { headers } from "next/headers";
import { redirect } from "next/navigation";
import { ProGiftClaim } from "@/components/pages/gift/ProGiftClaim";
import type { ProGiftView } from "@/lib/checkout/pro-gift";
import { proGiftsEnabled, viewProGift } from "@/lib/checkout/pro-gift-server";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";

export const dynamic = "force-dynamic";

const title = "Someone gave you Cap Pro";
const description = "Open your gift and turn on Cap Pro.";

export const metadata: Metadata = {
	title: `${title} | Cap`,
	description,
	openGraph: { title, description },
	twitter: { title, description },
	robots: { index: false, follow: false },
	referrer: "origin",
};

export default async function GiftPage(props: {
	params: Promise<{ code: string }>;
}) {
	if (!proGiftsEnabled()) redirect("/pricing");

	const [{ code }, user, requestHeaders] = await Promise.all([
		props.params,
		getCurrentUser(),
		headers(),
	]);
	const view: ProGiftView = (await isRateLimited(RATE_LIMIT_IDS.PRO_GIFT, {
		headers: requestHeaders,
	}))
		? { status: "rate_limited" }
		: await viewProGift(code, user).catch((error: unknown) => {
				console.error("Failed to open a Cap Pro gift:", error);
				return { status: "unavailable" } as const;
			});

	return (
		<ProGiftClaim
			code={code}
			initialView={view}
			email={user?.email ?? null}
			loginHref={`/login?${new URLSearchParams({ next: `/gift/${code}` })}`}
		/>
	);
}
