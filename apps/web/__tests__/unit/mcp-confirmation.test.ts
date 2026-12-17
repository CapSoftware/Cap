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
vi.mock("@/lib/mcp-import", () => ({
	importVideoFromUrl: async () => {
		calls.push(
			new Request("https://cap.so/api/v1/uploads", { method: "POST" }),
		);
		return { id: "video-2" };
	},
}));

const calls: Request[] = [];
const handler = async (request: Request) => {
	calls.push(request);
	const path = new URL(request.url).pathname;
	if (path.endsWith("/transcript"))
		return Response.json({
			revision: "rev-1",
			cues: [{ startMs: 0, endMs: 1_000, text: "Hello" }],
		});
	if (path.endsWith("/members"))
		return Response.json({ members: [{ userId: "user-1" }] });
	return Response.json({ id: "video-1", upload: { type: "put" } });
};
vi.mock("@/app/api/v1/[...route]/route", () => ({
	GET: handler,
	POST: handler,
	PATCH: handler,
	PUT: handler,
	DELETE: handler,
}));

const caller = {
	userId: "owner",
	email: "owner@example.com",
	activeOrganizationId: "org-1",
	tokenId: "token",
	expiresAt: new Date(Date.now() + 60_000),
	headers: new Headers(),
};

const sample = (schema: Record<string, unknown>) => {
	const properties = schema.properties as Record<
		string,
		{ type?: unknown; enum?: unknown[] }
	>;
	const input: Record<string, unknown> = {};
	for (const name of schema.required as string[]) {
		const property = properties[name];
		const type = Array.isArray(property?.type)
			? property.type[0]
			: property?.type;
		input[name] = property?.enum
			? property.enum[0]
			: type === "boolean"
				? true
				: type === "integer" || type === "number"
					? 1
					: type === "array"
						? []
						: `${name}-12345`;
	}
	if (input.expectedRevision) {
		input.expectedRevision = "rev-1";
		input.edits = [{ index: 0, text: "Hi" }];
	}
	if ("disableComments" in properties) input.disableComments = true;
	if (schema.properties && "url" in (schema.properties as object))
		input.url = "https://example.com/video.mp4";
	return input;
};

describe("hosted MCP write confirmation", () => {
	beforeEach(() => {
		calls.length = 0;
	});

	it("requires confirmed in the schema of every tool that changes data", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		const writes = mcpTools.filter((tool) => !tool.annotations.readOnlyHint);
		expect(writes.length).toBeGreaterThan(30);
		for (const tool of writes) {
			expect(tool.inputSchema.required).toContain("confirmed");
			expect(
				(tool.inputSchema.properties as Record<string, unknown>).confirmed,
			).toMatchObject({ type: "boolean", const: true });
		}
		for (const tool of mcpTools.filter(
			(entry) => entry.annotations.readOnlyHint,
		))
			expect(tool.inputSchema.required).not.toContain("confirmed");
	});

	it("never reaches the agent API without the user's confirmation", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		for (const tool of mcpTools.filter(
			(entry) => !entry.annotations.readOnlyHint,
		)) {
			for (const confirmed of [undefined, false]) {
				await expect(
					tool.run(caller, { ...sample(tool.inputSchema), confirmed }),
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
			calls.length = 0;
			await tool.run(caller, { ...sample(tool.inputSchema), confirmed: true });
			const writes = calls.filter((request) => request.method !== "GET");
			expect(writes.length, tool.name).toBeGreaterThan(0);
			for (const request of writes) {
				if (tool.name === "caps_import_url") continue;
				expect(request.headers.get("x-cap-confirmation")).toBe("user");
				const body = await request.clone().text();
				expect(body).not.toContain("confirmed");
			}
		}
	});

	it("replays a retried create but applies a repeated overwrite", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		const tool = (name: string) => {
			const found = mcpTools.find((entry) => entry.name === name);
			if (!found) throw new Error(name);
			return found;
		};
		const keys = async (name: string, input: Record<string, unknown>) => {
			calls.length = 0;
			await tool(name).run(caller, { ...input, confirmed: true });
			await tool(name).run(caller, { ...input, confirmed: true });
			return calls.map((request) => request.headers.get("idempotency-key"));
		};
		const [first, second] = await keys("caps_comment", {
			id: "video-1",
			content: "Hi",
		});
		expect(first).toMatch(/^mcp\.[0-9a-f]{64}$/);
		expect(second).toBe(first);
		const [other] = await keys("caps_comment", {
			id: "video-1",
			content: "Something else",
		});
		expect(other).not.toBe(first);
		const [a, b] = await keys("caps_set_visibility", {
			id: "video-1",
			public: true,
		});
		expect(a).not.toBe(b);
	});

	it("sends reads without a confirmation", async () => {
		const { callAgentApi } = await import("@/lib/mcp-agent-api");
		await callAgentApi(caller, ["caps:read"], "GET", "/caps");
		expect(calls[0]?.headers.has("x-cap-confirmation")).toBe(false);
	});
});
