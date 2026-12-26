import { serverEnv } from "@cap/env";
import { emailMatchesList, isBlockedAccountEmail } from "./domain-utils.ts";

/**
 * Whether an account may do more than watch and comment. Reads
 * CAP_CREATOR_EMAILS; when it is unset every account may.
 */
export function isCreatorEmail(email: string | null | undefined): boolean {
	const list = serverEnv().CAP_CREATOR_EMAILS;
	if (!list?.trim()) return true;
	return !!email && emailMatchesList(email, list);
}

/**
 * Whether an API key or token of this account is refused. Watching and
 * commenting need no key, so an account that may only do that gets none.
 */
export function isAccountAccessRefused(
	email: string | null | undefined,
): boolean {
	return isBlockedAccountEmail(email) || !isCreatorEmail(email);
}
