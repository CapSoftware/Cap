import { describe, expect, it } from "vitest";
import { isRateLimited, RATE_LIMIT_IDS } from "../../lib/rate-limit";

describe("upload probe account quota", () => {
	it("allows six requests per account and limits the seventh independently of other accounts", async () => {
		const headers = new Headers();
		for (let request = 0; request < 6; request += 1) {
			expect(
				await isRateLimited(RATE_LIMIT_IDS.DESKTOP_UPLOAD_HEALTH, {
					key: "probe-quota-fixture-a",
					headers,
				}),
			).toBe(false);
		}
		expect(
			await isRateLimited(RATE_LIMIT_IDS.DESKTOP_UPLOAD_HEALTH, {
				key: "probe-quota-fixture-a",
				headers,
			}),
		).toBe(true);
		expect(
			await isRateLimited(RATE_LIMIT_IDS.DESKTOP_UPLOAD_HEALTH, {
				key: "probe-quota-fixture-b",
				headers,
			}),
		).toBe(false);
	});
});
