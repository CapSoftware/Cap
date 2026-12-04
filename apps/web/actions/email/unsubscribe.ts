"use server";

import { redirect } from "next/navigation";
import { unsubscribeWithToken } from "@/lib/email-unsubscribe-server";

export async function unsubscribeFromEmails(formData: FormData) {
	const userId = formData.get("u");
	const token = formData.get("t");
	const result = await unsubscribeWithToken(userId, token);
	const params = new URLSearchParams({ status: result });
	if (typeof userId === "string" && typeof token === "string") {
		params.set("u", userId);
		params.set("t", token);
	}
	redirect(`/email/unsubscribe?${params.toString()}`);
}
