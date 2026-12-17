import { createHash } from "node:crypto";
import { describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({ WEB_URL: "https://cap.so" }),
}));
vi.mock("@/lib/mcp-auth", () => ({
	authenticateMcpBearer: async (authorization: string | null) =>
		authorization === "Bearer valid"
			? {
					tokenId: "token",
					userId: "owner",
					clientId: "client",
					email: "owner@example.com",
					activeOrganizationId: "org",
					scopes: ["caps:read"],
					expiresAt: new Date(Date.now() + 60_000),
				}
			: null,
	mcpIssuer: () => "https://cap.so",
	mcpResource: () => "https://cap.so/api/mcp",
	mcpProtectedResourceMetadataUrl: () =>
		"https://cap.so/.well-known/oauth-protected-resource/api/mcp",
}));
vi.mock("@/lib/mcp-data", () => ({
	listMcpCaps: async () => ({ caps: [], nextCursor: null }),
	getMcpCap: async () => null,
	getMcpCapContext: async () => null,
}));

const sha256 = (text: string) =>
	createHash("sha256").update(text).digest("hex");

describe("regular Cap MCP is unchanged by the Infra MCP", () => {
	it("lists the same tools and serves the same server card", async () => {
		const { POST } = await import("@/app/api/mcp/route");
		const { GET } = await import("@/app/.well-known/mcp/route");
		const listed = await POST(
			new Request("https://cap.so/api/mcp", {
				method: "POST",
				headers: {
					Authorization: "Bearer valid",
					"Content-Type": "application/json",
					Accept: "application/json, text/event-stream",
				},
				body: JSON.stringify({
					jsonrpc: "2.0",
					id: 1,
					method: "tools/list",
					params: {},
				}),
			}),
		);
		const data = (await listed.text())
			.split("\n")
			.find((line) => line.startsWith("data: "));
		const tools = JSON.stringify(JSON.parse(data?.slice(6) ?? "").result.tools);
		const card = await (await GET()).text();
		expect(sha256(tools)).toBe(
			"47528485b6e1c0a788a1d221f2d96973b6b518e3710c9b7eb80081d2a11c5184",
		);
		expect(sha256(card)).toBe(
			"4b83e08a7a95cb671a0cacae3c528d257299d7f4c901316d261930afad97980d",
		);
	});
});
