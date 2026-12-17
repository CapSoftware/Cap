import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("@cap/web-backend", () => ({
	withInProcessAgentPrincipal: (request: Request) => request,
}));
vi.mock("@/lib/rate-limit", () => ({
	firewallRequestHeaders: () => new Headers(),
	isRateLimited: async () => false,
	RATE_LIMIT_IDS: { MCP_VIDEO_UPLOAD: "rl_mcp_video_upload" },
}));
vi.mock("@/lib/mcp-auth", () => ({
	mcpIssuer: () => "https://cap.so",
}));
vi.mock("@/lib/mcp-import", () => ({
	limitVideoUploads: async () => undefined,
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
	scopes: [
		"caps:read",
		"library:read",
		"organizations:read",
		"profile:read",
		"caps:comment",
		"caps:write",
		"caps:upload",
		"library:write",
		"caps:process",
		"analytics:read",
		"notifications:read",
		"notifications:write",
		"caps:delete",
		"organizations:manage",
		"organizations:members",
	],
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

	it("replays a create only when the caller reuses its key", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		const comment = mcpTools.find((entry) => entry.name === "caps_comment");
		if (!comment) throw new Error("caps_comment");
		expect(
			(comment.inputSchema.properties as Record<string, unknown>)
				.idempotencyKey,
		).toMatchObject({ type: "string" });
		const keys = async (input: Record<string, unknown>) => {
			calls.length = 0;
			await comment.run(caller, { ...input, confirmed: true });
			await comment.run(caller, { ...input, confirmed: true });
			return calls.map((request) => request.headers.get("idempotency-key"));
		};
		const [first, second] = await keys({
			id: "video-1",
			content: "+1",
			idempotencyKey: "retry-key-1",
		});
		expect(first).toBe("retry-key-1");
		expect(second).toBe("retry-key-1");
		const [a, b] = await keys({ id: "video-1", content: "+1" });
		expect(a).not.toBe(b);
		await expect(
			comment.run(caller, {
				id: "video-1",
				content: "+1",
				idempotencyKey: "bad key!",
				confirmed: true,
			}),
		).rejects.toMatchObject({ code: "INVALID_REQUEST" });
	});

	it("never sends the agent API a scope the user did not grant", async () => {
		const { mcpTools } = await import("@/lib/mcp-tools");
		const loom = mcpTools.find((entry) => entry.name === "caps_import_loom");
		if (!loom) throw new Error("caps_import_loom");
		const uploadOnly = { ...caller, scopes: ["caps:read", "caps:upload"] };
		calls.length = 0;
		await expect(
			loom.run(uploadOnly, {
				organizationId: "org-12345",
				loomUrl: "https://www.loom.com/share/abc",
				confirmed: true,
			}),
		).rejects.toMatchObject({
			code: "MISSING_PERMISSION",
			message: expect.stringContaining("Edit recordings and transcripts"),
		});
		await expect(
			loom.run(
				{ ...caller, scopes: ["caps:read", "caps:upload", "caps:write"] },
				{
					organizationId: "org-12345",
					loomUrl: "https://www.loom.com/share/abc",
					spaceName: "Imports",
					confirmed: true,
				},
			),
		).rejects.toMatchObject({
			message: expect.stringContaining("Organize your library"),
		});
		expect(calls).toHaveLength(0);
	});

	it("sends reads without a confirmation", async () => {
		const { callAgentApi } = await import("@/lib/mcp-agent-api");
		await callAgentApi(caller, ["caps:read"], "GET", "/caps");
		expect(calls[0]?.headers.has("x-cap-confirmation")).toBe(false);
	});
});
