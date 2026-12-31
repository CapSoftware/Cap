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
import { unsubscribeFromMarketing } from "@/lib/marketing-consent";

describe("unsubscribe link", () => {
	it("works for its own address only", () => {
		const url = new URL(unsubscribeUrl("Ana+cap@example.com"));
		expect(url.origin + url.pathname).toBe(
			"https://cap.test/api/email/unsubscribe",
		);
		const email = url.searchParams.get("email") ?? "";
		const token = url.searchParams.get("token") ?? "";

		expect(email).toBe("Ana+cap@example.com");
		expect(isUnsubscribeToken(email, token)).toBe(true);
		expect(isUnsubscribeToken("ana+cap@example.com", token)).toBe(true);
		expect(isUnsubscribeToken("other@example.com", token)).toBe(false);
		expect(isUnsubscribeToken(email, "")).toBe(false);
	});

	it("unsubscribes the contact in Loops", async () => {
		const request = vi.fn(async () => ({ success: true }));
		const api = { request } as never;
		expect(await unsubscribeFromMarketing("ana@example.com", api)).toBe(true);
		expect(request).toHaveBeenCalledExactlyOnceWith("contacts/update", "PUT", {
			email: "ana@example.com",
			subscribed: false,
		});
		expect(await unsubscribeFromMarketing("ana@example.com", null)).toBe(false);
		request.mockResolvedValueOnce({ success: false });
		expect(await unsubscribeFromMarketing("ana@example.com", api)).toBe(false);
	});
});
