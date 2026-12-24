import { isUnsubscribeToken } from "@cap/database/emails/unsubscribe";
import { Button } from "@cap/ui";
import type { Metadata } from "next";
import { redirect } from "next/navigation";
import { unsubscribeFromMarketing } from "@/lib/marketing-consent";

export const dynamic = "force-dynamic";

export const metadata: Metadata = {
	title: "Unsubscribe | Cap",
	robots: { index: false, follow: false },
	referrer: "origin",
};

const first = (value: string | string[] | undefined) =>
	(Array.isArray(value) ? value[0] : value) ?? "";

async function unsubscribe(email: string, token: string) {
	"use server";

	const link = new URLSearchParams({ email, token });
	const done =
		isUnsubscribeToken(email, token) &&
		(await unsubscribeFromMarketing(email).catch((error) => {
			console.error("Failed to unsubscribe an email address:", error);
			return false;
		}));
	redirect(`/unsubscribe?${link}&status=${done ? "done" : "failed"}`);
}

export default async function UnsubscribePage(props: {
	searchParams: Promise<{
		email?: string | string[];
		token?: string | string[];
		status?: string | string[];
	}>;
}) {
	const searchParams = await props.searchParams;
	const email = first(searchParams.email);
	const token = first(searchParams.token);
	const status = first(searchParams.status);
	const valid = Boolean(email) && isUnsubscribeToken(email, token);

	return (
		<div className="flex flex-col justify-center items-center px-5 py-32 mx-auto max-w-md text-center min-h-[60vh]">
			<h1 className="text-3xl font-medium text-gray-12">
				{valid && status === "done" ? "You're unsubscribed" : "Unsubscribe"}
			</h1>
			<p className="mt-3 text-base text-gray-11 text-pretty">
				{!valid ? (
					<>
						This link isn't valid. Email{" "}
						<a href="mailto:hello@cap.so" className="text-gray-12 underline">
							hello@cap.so
						</a>{" "}
						and we'll take you off the list.
					</>
				) : status === "done" ? (
					<>
						<span className="text-gray-12 break-words">{email}</span> won't get
						news or tips from Cap any more.
					</>
				) : (
					<>
						Stop news and tips from Cap to{" "}
						<span className="text-gray-12 break-words">{email}</span>. You'll
						still get sign-in codes, receipts and notifications.
					</>
				)}
			</p>
			{valid && status !== "done" && (
				<form action={unsubscribe.bind(null, email, token)} className="mt-6">
					<Button type="submit" variant="dark">
						Unsubscribe
					</Button>
				</form>
			)}
			{valid && status === "failed" && (
				<p role="alert" className="mt-4 text-sm text-gray-11">
					That didn't work. Try again, or email hello@cap.so.
				</p>
			)}
		</div>
	);
}
