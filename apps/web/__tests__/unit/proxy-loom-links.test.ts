import { NextRequest } from "next/server";
import { describe, expect, it, vi } from "vitest";
import { proxy } from "../../proxy";

vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({
			from: () => ({
				where: async () => [{ domainVerified: new Date() }],
			}),
		}),
	}),
}));

vi.mock("@cap/database/schema", () => ({ organizations: {} }));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({
		WEB_URL: "https://cap.so",
		VERCEL_URL_HOST: undefined,
		VERCEL_BRANCH_URL_HOST: undefined,
		VERCEL_PROJECT_PRODUCTION_URL_HOST: undefined,
	}),
}));

const loomId = "0123456789abcdef0123456789abcdef";
const request = (path: string) =>
	proxy(new NextRequest(`https://videos.example.com${path}`));

describe("Loom links on a custom domain", () => {
	it.each([`/share/${loomId}`, `/share/Demo-${loomId}`, `/embed/${loomId}`])(
		"serves %s on the custom domain",
		async (path) => {
			const response = await request(path);
			expect(response.status).toBe(200);
			expect(response.headers.get("location")).toBeNull();
		},
	);

	it.each(["/share/anything", "/embed/0123456789abcde"])(
		"still sends %s to the main origin",
		async (path) => {
			const response = await request(path);
			expect(response.status).toBe(307);
			expect(response.headers.get("location")).toBe(`https://cap.so${path}`);
		},
	);
});
