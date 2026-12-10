"use server";

import { getCurrentUser } from "@cap/database/auth/session";
import { userIsPro } from "@cap/utils";

export async function currentUserIsPro(): Promise<boolean> {
	const user = await getCurrentUser();
	return Boolean(user && userIsPro(user));
}
