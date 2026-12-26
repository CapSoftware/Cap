import { domainToUnicode } from "node:url";
import { eq } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { users } from "../schema.ts";

export function isSameStoredEmail(storedEmail: string, requestedEmail: string) {
	return storedEmail.toLowerCase() === requestedEmail;
}

// Sign-in addresses are stored with punycode domains, but accounts created
// before that keep the Unicode spelling of the same domain.
function getUnicodeDomainEmail(email: string) {
	const at = email.lastIndexOf("@");
	if (at < 1 || !email.includes("xn--", at)) return null;
	const domain = domainToUnicode(email.slice(at + 1));
	if (!domain) return null;
	const unicodeEmail = `${email.slice(0, at)}@${domain}`;
	return unicodeEmail === email ? null : unicodeEmail;
}

export async function findUserByStoredEmail(db: MySql2Database, email: string) {
	for (const candidate of [email, getUnicodeDomainEmail(email)]) {
		if (!candidate) continue;
		const [row] = await db
			.select()
			.from(users)
			.where(eq(users.email, candidate))
			.limit(1);
		if (row && isSameStoredEmail(row.email, candidate)) {
			return { row, email: candidate };
		}
	}
	return null;
}
