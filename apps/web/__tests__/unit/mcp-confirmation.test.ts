import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("@cap/web-backend", () => ({
	withInProcessAgentPrincipal: (request: Request) => request,
}));
vi.mock("@/lib/rate-limit", () => ({
	firewallRequestHeaders: () => new Headers(),
}));
vi.mock("@/lib/mcp-auth", () => ({
	mcpIssuer: () => "https://cap.so",
}));

const calls: Request[] = [];
const handler = async (request: Request) => {
	calls.push(request);
	return Response.json({ ok: true });
};
vi.mock("@/app/api/v1/[...route]/route", () => ({
	GET: handler,
	POST: handler,
	PATCH: handler,
}));

const caller = {
	userId: "owner",
	email: "owner@example.com",
	activeOrganizationId: "org-1",
	tokenId: "token",
	expiresAt: new Date(Date.now() + 60_000),
	headers: new Headers(),
};

const changes: Record<string, Record<string, unknown>> = {
	caps_comment: { id: "video-1", content: "Hi" },
	caps_reply: { id: "video-1", commentId: "comment-1", content: "Hi" },
	caps_update_title: { id: "video-1", title: "Renamed" },
	caps_set_visibility: { id: "video-1", public: false },
	caps_settings_update: { id: "video-1", disableComments: true },
	caps_move: { id: "video-1", container: "personal", organizationId: "org-1" },
	caps_process: { id: "video-1", target: "transcript" },
};

describe("hosted MCP write confirmation", () => {
	beforeEach(() => {
		calls.length = 0;
	});

	it("requires confirmed in the schema of every tool that changes data", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		const writes = mcpTools.filter((tool) => !tool.annotations.readOnlyHint);
		expect(writes.map((tool) => tool.name).sort()).toEqual(
			Object.keys(changes).sort(),
		);
		for (const tool of writes) {
			expect(tool.inputSchema.required).toContain("confirmed");
			expect(
				(tool.inputSchema.properties as Record<string, unknown>).confirmed,
			).toMatchObject({ type: "boolean", const: true });
		}
	});

	it("never reaches the agent API without the user's confirmation", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		for (const tool of mcpTools.filter(
			(entry) => !entry.annotations.readOnlyHint,
		)) {
			for (const confirmed of [undefined, false]) {
				await expect(
					tool.run(caller, { ...changes[tool.name], confirmed }),
				).rejects.toMatchObject({ code: "CONFIRMATION_REQUIRED" });
			}
		}
		expect(calls).toHaveLength(0);
	});

	it("marks a change confirmed only when the user approved it", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		for (const tool of mcpTools.filter(
			(entry) => !entry.annotations.readOnlyHint,
		)) {
			await tool.run(caller, { ...changes[tool.name], confirmed: true });
			const request = calls.at(-1);
			expect(request?.headers.get("x-cap-confirmation")).toBe("user");
			expect(JSON.stringify(await request?.clone().json())).not.toContain(
				"confirmed",
			);
		}
		expect(calls).toHaveLength(Object.keys(changes).length);
	});

	it("sends reads without a confirmation", async () => {
		const { callAgentApi } = await import("@/lib/mcp-agent-api");
		await callAgentApi(caller, ["caps:read"], "GET", "/caps");
		expect(calls[0]?.headers.has("x-cap-confirmation")).toBe(false);
	});
});
