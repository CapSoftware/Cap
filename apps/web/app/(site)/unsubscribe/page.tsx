import { Button } from "@cap/ui";
import type { Metadata } from "next";
import { cookies } from "next/headers";
import { redirect } from "next/navigation";
import { unsubscribeFromMarketing } from "@/lib/marketing-consent";
import {
	readUnsubscribeCookie,
	UNSUBSCRIBE_COOKIE,
	unsubscribeCookieOptions,
	unsubscribeCookieValue,
} from "@/lib/unsubscribe-cookie";

export const dynamic = "force-dynamic";

export const metadata: Metadata = {
	title: "Unsubscribe | Cap",
	robots: { index: false, follow: false },
};

async function unsubscribe(email: string) {
	"use server";

	const link = await readUnsubscribeCookie();
	if (!link || link.email !== email) redirect("/unsubscribe?invalid=1");
	const done = await unsubscribeFromMarketing(email).catch((error) => {
		console.error("Failed to unsubscribe an email address:", error);
		return false;
	});
	// Setting the cookie renders this page again with the result.
	(await cookies()).set(
		UNSUBSCRIBE_COOKIE,
		unsubscribeCookieValue({
			email,
			token: link.token,
			status: done ? "done" : "failed",
		}),
		unsubscribeCookieOptions(),
	);
}

export default async function UnsubscribePage(props: {
	searchParams: Promise<{ invalid?: string }>;
}) {
	const { invalid } = await props.searchParams;
	const link = invalid ? null : await readUnsubscribeCookie();

	return (
		<div className="flex flex-col justify-center items-center px-5 py-32 mx-auto max-w-md text-center min-h-[60vh]">
			<h1 className="text-3xl font-medium text-gray-12">
				{link?.status === "done" ? "You're unsubscribed" : "Unsubscribe"}
			</h1>
			<p className="mt-3 text-base text-gray-11 text-pretty">
				{!link ? (
					<>
						This link isn't valid. Email{" "}
						<a href="mailto:hello@cap.so" className="text-gray-12 underline">
							hello@cap.so
						</a>{" "}
						and we'll take you off the list.
					</>
				) : link.status === "done" ? (
					<>
						<span className="text-gray-12 break-words">{link.email}</span> won't
						get news or tips from Cap any more.
					</>
				) : (
					<>
						Stop news and tips from Cap to{" "}
						<span className="text-gray-12 break-words">{link.email}</span>.
						You'll still get sign-in codes, receipts and notifications.
					</>
				)}
			</p>
			{link && link.status !== "done" && (
				<form action={unsubscribe.bind(null, link.email)} className="mt-6">
					<Button type="submit" variant="dark">
						Unsubscribe
					</Button>
				</form>
			)}
			{link?.status === "failed" && (
				<p role="alert" className="mt-4 text-sm text-gray-11">
					That didn't work. Try again, or email hello@cap.so.
				</p>
			)}
		</div>
	);
}
