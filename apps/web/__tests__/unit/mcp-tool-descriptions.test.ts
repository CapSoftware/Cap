import { describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("@cap/web-backend", () => ({
	withInProcessAgentPrincipal: (request: Request) => request,
}));
vi.mock("@/lib/rate-limit", () => ({
	firewallRequestHeaders: () => new Headers(),
	isRateLimited: async () => false,
	RATE_LIMIT_IDS: {},
}));
vi.mock("@/lib/mcp-auth", () => ({ mcpIssuer: () => "https://cap.so" }));

describe("hosted MCP tool descriptions", () => {
	it("describe each tool on its own, without directing the model", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		const names = new Set([
			...mcpTools.map((tool) => tool.name),
			"caps_list",
			"caps_get",
			"caps_context",
		]);
		for (const tool of mcpTools) {
			const texts = [
				tool.description,
				...Object.values(
					(tool.inputSchema.properties ?? {}) as Record<
						string,
						{ description?: string }
					>,
				).map((property) => property.description ?? ""),
			];
			for (const text of texts) {
				for (const name of names)
					expect(text, `${tool.name}: ${text}`).not.toMatch(
						new RegExp(`\\b${name}\\b`),
					);
				expect(text, `${tool.name}: ${text}`).not.toMatch(
					/\b(only call|then call|ask the user|you must|always call|never call)\b/i,
				);
			}
		}
	});
});
