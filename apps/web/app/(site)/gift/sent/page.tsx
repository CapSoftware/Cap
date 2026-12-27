import type { Metadata } from "next";
import { redirect } from "next/navigation";
import { ProGiftSent } from "@/components/pages/gift/ProGiftSent";
import {
	loadSentProGifts,
	proGiftsEnabled,
} from "@/lib/checkout/pro-gift-server";

export const dynamic = "force-dynamic";

export const metadata: Metadata = {
	title: "Your gift | Cap",
	robots: { index: false, follow: false },
	referrer: "origin",
};

export default async function GiftSentPage(props: {
	searchParams: Promise<{ session_id?: string | string[] }>;
}) {
	if (!proGiftsEnabled()) redirect("/pricing");

	const { session_id: sessionId } = await props.searchParams;
	const sent =
		typeof sessionId === "string" ? await loadSentProGifts(sessionId) : null;
	if (!sent) redirect("/pricing");

	return <ProGiftSent sent={sent} />;
}
