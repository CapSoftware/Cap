import type { Metadata } from "next";
import { unsubscribeFromEmails } from "@/actions/email/unsubscribe";
import { CARD } from "@/components/pages/checkout/CheckoutShell";
import { htSans } from "@/components/pages/HomeTwo/fonts";
import { BTN_PRIMARY, CREAM, grainBg } from "@/components/pages/HomeTwo/theme";
import { verifyUnsubscribeToken } from "@/lib/email-unsubscribe";

export const dynamic = "force-dynamic";

export const metadata: Metadata = {
	title: "Email preferences | Cap",
	robots: { index: false, follow: false },
};

const first = (value: string | string[] | undefined) =>
	Array.isArray(value) ? value[0] : value;

export default async function UnsubscribePage(props: {
	searchParams: Promise<{
		u?: string | string[];
		t?: string | string[];
		status?: string | string[];
	}>;
}) {
	const searchParams = await props.searchParams;
	const userId = first(searchParams.u);
	const token = first(searchParams.t);
	const status = first(searchParams.status);
	const valid = verifyUnsubscribeToken(userId, token);

	const content =
		!valid || status === "invalid"
			? {
					title: "This link isn't valid",
					body: "Use the unsubscribe link in your most recent email from Cap, or reply to that email and we'll take you off the list.",
				}
			: status === "done"
				? {
						title: "You're unsubscribed",
						body: "You won't get product or marketing emails from Cap anymore. Account and security emails still arrive.",
					}
				: {
						title: "Unsubscribe from Cap emails",
						body: "You'll stop getting product and marketing emails from Cap. Account and security emails still arrive.",
					};
	const showButton = valid && status !== "done" && status !== "invalid";

	return (
		<div
			data-header-flat
			data-site-banner-off
			className={`${htSans.className} ${htSans.variable} flex min-h-[70vh] items-center justify-center px-4 pb-16 pt-[96px] text-[#111111]`}
			style={grainBg(CREAM)}
		>
			<div className={`${CARD} w-full max-w-[440px]`}>
				<h1 className="text-[24px] font-normal leading-tight tracking-[-0.02em]">
					{content.title}
				</h1>
				<p className="mt-3 text-[15px] leading-6 text-[rgba(17,17,17,0.66)]">
					{content.body}
				</p>
				{status === "failed" && (
					<p className="mt-3 text-[15px] leading-6 text-[#B42318]">
						That didn't go through. Please try again in a moment.
					</p>
				)}
				{showButton && userId && token && (
					<form action={unsubscribeFromEmails} className="mt-6">
						<input type="hidden" name="u" value={userId} />
						<input type="hidden" name="t" value={token} />
						<button type="submit" className={`${BTN_PRIMARY} w-full`}>
							Unsubscribe
						</button>
					</form>
				)}
			</div>
		</div>
	);
}
