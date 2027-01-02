import { describe, expect, it, vi } from "vitest";
import { GET } from "@/app/(org)/dashboard/recording-recovery/route";

const getCurrentUser = vi.hoisted(() => vi.fn());
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser }));
vi.mock("next/navigation", () => ({
	redirect: (path: string) => {
		throw new Error(path);
	},
}));

describe("browser recording recovery", () => {
	it("returns to recovery after signing in", async () => {
		getCurrentUser.mockResolvedValue(null);
		await expect(GET()).rejects.toThrow(
			"/login?next=%2Fdashboard%2Frecording-recovery",
		);
	});

	it("isolates local recordings from analytics and network requests", async () => {
		getCurrentUser.mockResolvedValue({ id: "signed-in-user" });
		const response = await GET();
		const policy = response.headers.get("content-security-policy");
		expect(policy).toContain("default-src 'none'");
		expect(policy).toContain("frame-ancestors 'none'");
		expect(policy).not.toContain("connect-src");
		expect(response.headers.get("cache-control")).toContain("no-store");
		const html = await response.text();
		expect(html).not.toContain("signed-in-user");
		expect(html.match(/<script[^>]*>/g)).toEqual([
			'<script type="module" src="/recording-recovery.js">',
		]);
	});
});
