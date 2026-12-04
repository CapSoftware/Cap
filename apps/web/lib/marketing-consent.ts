import {
	createLoopsClient,
	type LoopsClient,
} from "@cap/database/loops/client";

export type MarketingConsent = "subscribed" | "unsubscribed" | "unknown";

type LoopsContact = {
	subscribed?: boolean;
	capConsent?: string;
	mailingLists?: Record<string, boolean>;
};

const loopsClient = (): LoopsClient | null => {
	const key = process.env.LOOPS_API_KEY;
	return key ? createLoopsClient(key) : null;
};

export const consentFromContacts = (
	contacts: LoopsContact[],
	listId: string | undefined,
): MarketingConsent => {
	if (contacts.length !== 1 || !listId) return "unknown";
	const [contact] = contacts;
	if (!contact) return "unknown";
	return contact.subscribed === true &&
		contact.mailingLists?.[listId] === true &&
		contact.capConsent !== "unsubscribed" &&
		contact.capConsent !== "suppressed"
		? "subscribed"
		: "unsubscribed";
};

export async function marketingConsent(
	email: string,
	api: LoopsClient | null = loopsClient(),
): Promise<MarketingConsent> {
	if (!api) return "unknown";
	const contacts = await api.request<LoopsContact[]>(
		`contacts/find?email=${encodeURIComponent(email)}`,
	);
	return consentFromContacts(
		Array.isArray(contacts) ? contacts : [],
		process.env.LOOPS_MAILING_LIST_ID?.trim() || undefined,
	);
}

export async function unsubscribeFromMarketing(
	email: string,
	api: LoopsClient | null = loopsClient(),
): Promise<boolean> {
	if (!api) return false;
	await api.request("contacts/update", "PUT", {
		email,
		subscribed: false,
		capConsent: "unsubscribed",
	});
	return true;
}
