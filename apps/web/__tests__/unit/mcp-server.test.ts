import { beforeAll, describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("@/lib/mcp-auth", () => ({
	authenticateMcpBearer: async (authorization: string | null) =>
		authorization === "Bearer all"
			? {
					tokenId: "token",
					userId: "owner",
					clientId: "client",
					email: "owner@example.com",
					activeOrganizationId: "org",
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
					expiresAt: new Date(Date.now() + 60_000),
				}
			: authorization === "Bearer valid"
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
	listMcpCaps: async () => ({
		caps: [{ id: "video-1", title: "Demo" }],
		nextCursor: null,
	}),
	getMcpCap: async (_userId: string, id: string) =>
		id === "video-1"
			? { id, title: "Demo", url: "https://cap.so/s/video-1" }
			: null,
	getMcpCapContext: async () => ({
		id: "video-1",
		title: "Demo",
		url: "https://cap.so/s/video-1",
		summary: "A recording",
		transcriptStatus: "available",
		cues: [
			{
				startMs: 1_000,
				endMs: 2_000,
				text: "Hello",
				url: "https://cap.so/s/video-1?t=1",
			},
		],
		hasMoreCues: false,
	}),
}));

describe("hosted MCP transport", () => {
	let POST: typeof import("@/app/api/mcp/route").POST;
	let GET: typeof import("@/app/api/mcp/route").GET;
	let OPTIONS: typeof import("@/app/api/mcp/route").OPTIONS;

	beforeAll(async () => {
		const route = await import("@/app/api/mcp/route");
		POST = route.POST;
		GET = route.GET;
		OPTIONS = route.OPTIONS;
	});

	const request = (body: Record<string, unknown>, token = "valid") =>
		new Request("https://cap.so/api/mcp", {
			method: "POST",
			headers: {
				Authorization: `Bearer ${token}`,
				"Content-Type": "application/json",
				Accept: "application/json, text/event-stream",
			},
			body: JSON.stringify(body),
		});

	it("challenges unauthenticated requests with protected resource metadata", async () => {
		const response = await POST(
			request({ jsonrpc: "2.0", id: 1, method: "initialize" }, "invalid"),
		);
		expect(response.status).toBe(401);
		expect(response.headers.get("www-authenticate")).toContain(
			"oauth-protected-resource/api/mcp",
		);
		expect((await GET(new Request("https://cap.so/api/mcp"))).status).toBe(401);
	});

	it("rejects an unapproved browser origin", async () => {
		const response = await OPTIONS(
			new Request("https://cap.so/api/mcp", {
				method: "OPTIONS",
				headers: { Origin: "https://attacker.example" },
			}),
		);
		expect(response.status).toBe(403);
	});

	it("preserves browser preflight and OAuth challenge headers", async () => {
		for (const origin of ["https://chatgpt.com", "https://grok.com"]) {
			const preflight = await OPTIONS(
				new Request("https://cap.so/api/mcp", {
					method: "OPTIONS",
					headers: { Origin: origin },
				}),
			);
			expect(preflight.status).toBe(204);
			expect(preflight.headers.get("access-control-allow-origin")).toBe(origin);
			expect(preflight.headers.get("cache-control")).toBe("no-store");
			const unauthorized = await POST(
				new Request("https://cap.so/api/mcp", {
					method: "POST",
					headers: { Origin: origin, "Content-Type": "application/json" },
					body: "{}",
				}),
			);
			expect(unauthorized.status).toBe(401);
			expect(unauthorized.headers.get("access-control-allow-origin")).toBe(
				origin,
			);
			expect(unauthorized.headers.get("www-authenticate")).toContain(
				"resource_metadata",
			);
		}
	});

	it("keeps host, origin, media type, and body limits ahead of MCP dispatch", async () => {
		const payload = { jsonrpc: "2.0", id: 1, method: "initialize" };
		const blockedOrigin = request(payload);
		blockedOrigin.headers.set("Origin", "https://attacker.example");
		expect((await POST(blockedOrigin)).status).toBe(403);
		const wrongHost = new Request("https://elsewhere.example/api/mcp", {
			method: "POST",
			headers: { Authorization: "Bearer valid" },
			body: JSON.stringify(payload),
		});
		expect((await POST(wrongHost)).status).toBe(421);
		const wrongMediaType = request(payload);
		wrongMediaType.headers.set("Content-Type", "text/plain");
		expect((await POST(wrongMediaType)).status).toBe(415);
		const oversized = request(payload);
		oversized.headers.set("Content-Length", "524289");
		expect((await POST(oversized)).status).toBe(413);
	});

	it.each<[Record<string, string>, number]>([
		[{ Host: "cap.so" }, 401],
		[{ Host: "cap.so:443" }, 401],
		[{ Host: "web:3000", "X-Forwarded-Host": "cap.so, proxy.internal" }, 401],
		[{ Host: "attacker.example" }, 421],
		[{ Host: "cap.so:3000" }, 421],
		[{ Host: "cap.so", "X-Forwarded-Host": "attacker.example" }, 421],
		[{ Host: "0.0.0.0:3000" }, 421],
		[{ Host: "cap.so:port" }, 421],
		[{}, 421],
	])("checks the public host: %j", async (headers, status) => {
		const response = await POST(
			new Request("https://0.0.0.0:3000/api/mcp", {
				method: "POST",
				headers,
				body: "{}",
			}),
		);
		expect(response.status).toBe(status);
	});

	it("rejects a rebound page that forges the forwarded host", async () => {
		const response = await POST(
			new Request("https://0.0.0.0:3000/api/mcp", {
				method: "POST",
				headers: {
					Host: "attacker.example",
					Origin: "http://attacker.example",
					"X-Forwarded-Host": "cap.so",
				},
				body: "{}",
			}),
		);
		expect(response.status).toBe(403);
	});

	it("initializes, lists three read-only tools, and reads a recording", async () => {
		const initialized = await POST(
			request({
				jsonrpc: "2.0",
				id: 1,
				method: "initialize",
				params: {
					protocolVersion: "2025-11-25",
					capabilities: {},
					clientInfo: { name: "test", version: "1.0.0" },
				},
			}),
		);
		expect(initialized.status).toBe(200);
		const listed = await POST(
			request({ jsonrpc: "2.0", id: 2, method: "tools/list", params: {} }),
		);
		expect(listed.status).toBe(200);
		const listBody = await listed.text();
		expect(listBody).toContain("caps_list");
		expect(listBody).toContain("caps_get");
		expect(listBody).toContain("caps_context");
		expect(listBody).toContain('"openWorldHint":false');
		const data = listBody.split("\n").find((line) => line.startsWith("data: "));
		expect(data).toBeDefined();
		const tools = JSON.parse(data?.slice(6) ?? "").result.tools;
		expect(tools).toEqual(
			expect.arrayContaining([
				expect.objectContaining({
					name: "caps_list",
					annotations: expect.objectContaining({
						title: "List Cap recordings",
					}),
				}),
				expect.objectContaining({
					name: "caps_get",
					annotations: expect.objectContaining({
						title: "Get a Cap recording",
					}),
				}),
				expect.objectContaining({
					name: "caps_context",
					annotations: expect.objectContaining({
						title: "Read a Cap recording",
					}),
				}),
			]),
		);
		expect(listBody).not.toContain("caps_delete");
		const called = await POST(
			request({
				jsonrpc: "2.0",
				id: 3,
				method: "tools/call",
				params: { name: "caps_context", arguments: { id: "video-1" } },
			}),
		);
		expect(called.status).toBe(200);
		expect(await called.text()).toContain("A recording");
	});

	const toolsOf = async (response: Response) => {
		const data = (await response.text())
			.split("\n")
			.find((line) => line.startsWith("data: "));
		return JSON.parse(data?.slice(6) ?? "").result.tools as {
			name: string;
			title?: string;
			annotations?: Record<string, unknown>;
			_meta?: Record<string, unknown>;
		}[];
	};

	it("lists tools by granted scope and refuses calls outside it", async () => {
		const list = { jsonrpc: "2.0", id: 1, method: "tools/list", params: {} };
		const readTools = await toolsOf(await POST(request(list)));
		expect(readTools.map((tool) => tool.name).sort()).toEqual([
			"caps_comments",
			"caps_context",
			"caps_get",
			"caps_list",
			"caps_settings_get",
			"caps_shares_get",
			"caps_status",
			"caps_transcript",
			"fetch",
			"operations_get",
			"search",
		]);
		const allTools = await toolsOf(await POST(request(list, "all")));
		const { mcpTools } = await import("@/lib/mcp-tools");
		expect(allTools.map((tool) => tool.name).sort()).toEqual(
			[
				"caps_list",
				"caps_get",
				"caps_context",
				...mcpTools.map((tool) => tool.name),
			].sort(),
		);
		expect(allTools.length).toBeGreaterThan(55);
		expect(
			allTools.find((tool) => tool.name === "caps_import_url"),
		).toMatchObject({ _meta: { "openai/fileParams": ["file"] } });
		for (const tool of allTools) {
			expect(tool.name.length).toBeLessThan(64);
			expect(tool.title).toBeTruthy();
			for (const hint of [
				"readOnlyHint",
				"destructiveHint",
				"idempotentHint",
				"openWorldHint",
			])
				expect(typeof tool.annotations?.[hint]).toBe("boolean");
			expect(tool.annotations?.openWorldHint).toBe(false);
		}
		const outside = await POST(
			request({
				jsonrpc: "2.0",
				id: 2,
				method: "tools/call",
				params: {
					name: "caps_comment",
					arguments: { id: "video-1", content: "Hi" },
				},
			}),
		);
		expect(outside.status).toBe(403);
		expect(outside.headers.get("www-authenticate")).toBe(
			'Bearer error="insufficient_scope", scope="caps:read caps:comment", resource_metadata="https://cap.so/.well-known/oauth-protected-resource/api/mcp"',
		);
		const unconfirmed = await POST(
			request(
				{
					jsonrpc: "2.0",
					id: 3,
					method: "tools/call",
					params: {
						name: "caps_comment",
						arguments: { id: "video-1", content: "Hi" },
					},
				},
				"all",
			),
		);
		expect(unconfirmed.status).toBe(200);
		const unconfirmedText = await unconfirmed.text();
		expect(unconfirmedText).toContain('"isError":true');
		expect(unconfirmedText).toContain("confirmed");
		const challenge = await POST(request(list, "invalid"));
		expect(challenge.headers.get("www-authenticate")).toContain(
			'scope="caps:read library:read organizations:read profile:read caps:comment caps:write caps:upload library:write caps:process analytics:read notifications:read notifications:write caps:delete organizations:manage organizations:members"',
		);
	});

	it("accepts requests without an MCP-Protocol-Version header", async () => {
		const plain = request({
			jsonrpc: "2.0",
			id: 1,
			method: "tools/list",
			params: {},
		});
		expect(plain.headers.has("mcp-protocol-version")).toBe(false);
		const response = await POST(plain);
		expect(response.status).toBe(200);
		expect((await toolsOf(response)).length).toBeGreaterThan(0);
	});

	it("asks a client that supports elicitation before a delete", async () => {
		const call = (inputResponses?: Record<string, unknown>) =>
			POST(
				new Request("https://cap.so/api/mcp", {
					method: "POST",
					headers: {
						Authorization: "Bearer all",
						"Content-Type": "application/json",
						"MCP-Protocol-Version": "2026-07-28",
						"Mcp-Method": "tools/call",
						"Mcp-Name": "caps_delete",
					},
					body: JSON.stringify({
						jsonrpc: "2.0",
						id: 9,
						method: "tools/call",
						params: {
							name: "caps_delete",
							arguments: { id: "video-1", confirmed: true },
							...(inputResponses ? { inputResponses } : {}),
							_meta: {
								"io.modelcontextprotocol/protocolVersion": "2026-07-28",
								"io.modelcontextprotocol/clientInfo": {
									name: "test",
									version: "1.0.0",
								},
								"io.modelcontextprotocol/clientCapabilities": {
									elicitation: { form: {} },
								},
							},
						},
					}),
				}),
			);
		const asked = await call();
		expect(asked.status).toBe(200);
		const askedText = await asked.text();
		expect(askedText).toContain("input_required");
		expect(askedText).toContain("This cannot be undone");
		const declined = await call({ approve: { action: "decline" } });
		const declinedText = await declined.text();
		expect(declinedText).toContain("did not approve");
	});

	it("serves modern per-request tool and app resource calls", async () => {
		const meta = {
			"io.modelcontextprotocol/protocolVersion": "2026-07-28",
			"io.modelcontextprotocol/clientInfo": { name: "test", version: "1.0.0" },
			"io.modelcontextprotocol/clientCapabilities": {},
		};
		const modern = (
			method: string,
			params: Record<string, unknown>,
			name?: string,
		) =>
			new Request("https://cap.so/api/mcp", {
				method: "POST",
				headers: {
					Authorization: "Bearer valid",
					"Content-Type": "application/json",
					"MCP-Protocol-Version": "2026-07-28",
					"Mcp-Method": method,
					...(name ? { "Mcp-Name": name } : {}),
				},
				body: JSON.stringify({
					jsonrpc: "2.0",
					id: 4,
					method,
					params: { ...params, _meta: meta },
				}),
			});
		const listed = await POST(modern("tools/list", {}));
		expect(listed.status).toBe(200);
		expect(await listed.text()).toContain("caps_context");
		const resource = await POST(
			modern(
				"resources/read",
				{
					uri: "ui://cap/recording-card.html",
				},
				"ui://cap/recording-card.html",
			),
		);
		expect(resource.status).toBe(200);
		expect(await resource.text()).toContain("text/html;profile=mcp-app");
		const mismatchRequest = modern("tools/list", {});
		mismatchRequest.headers.set("Mcp-Method", "tools/call");
		const mismatched = await POST(mismatchRequest);
		expect(mismatched.status).toBe(400);
	});
});
