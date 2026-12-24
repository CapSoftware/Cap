import { describe, expect, it, vi } from "vitest";

vi.mock("@cap/env", () => ({
	buildEnv: {},
	serverEnv: () => ({
		WEB_URL: "https://cap.test",
		NEXTAUTH_SECRET: "test-secret-that-is-long-enough",
		CAP_DERIVED_SERVER_SECRETS: false,
	}),
}));

import {
	isUnsubscribeToken,
	unsubscribeUrl,
} from "@cap/database/emails/unsubscribe";
import {
	hasUnsubscribed,
	unsubscribeFromMarketing,
} from "@/lib/marketing-consent";

const loops = (contacts: unknown[]) => {
	const request = vi.fn(async (path: string) =>
		path.startsWith("contacts/find") ? contacts : { success: true },
	);
	return { api: { request } as never, request };
};

describe("unsubscribe link", () => {
	it("works for its own address only", () => {
		const url = new URL(unsubscribeUrl("Ana+cap@example.com"));
		expect(url.origin + url.pathname).toBe("https://cap.test/unsubscribe");
		const email = url.searchParams.get("email") ?? "";
		const token = url.searchParams.get("token") ?? "";

		expect(email).toBe("Ana+cap@example.com");
		expect(isUnsubscribeToken(email, token)).toBe(true);
		expect(isUnsubscribeToken("ana+cap@example.com", token)).toBe(true);
		expect(isUnsubscribeToken("other@example.com", token)).toBe(false);
		expect(isUnsubscribeToken(email, "")).toBe(false);
	});

	it("unsubscribes the contact in Loops", async () => {
		const { api, request } = loops([]);
		expect(await unsubscribeFromMarketing("ana@example.com", api)).toBe(true);
		expect(request).toHaveBeenCalledExactlyOnceWith("contacts/update", "PUT", {
			email: "ana@example.com",
			subscribed: false,
		});
		expect(await unsubscribeFromMarketing("ana@example.com", null)).toBe(false);
	});

	it.each([
		[[{ subscribed: false }], true],
		[[{ subscribed: true }], false],
		[[], false],
	])("reads the contact's choice from %j", async (contacts, expected) => {
		expect(await hasUnsubscribed("ana@example.com", loops(contacts).api)).toBe(
			expected,
		);
	});
});
