import { beforeAll, describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
const registered = vi.hoisted(() => ({ clients: [] as unknown[] }));
vi.mock("@cap/database", () => ({
	db: () => ({
		transaction: async (callback: (tx: unknown) => Promise<unknown>) =>
			callback({
				insert: () => ({
					values: (row: Record<string, unknown>) => {
						if ("clientId" in row) registered.clients.push(row);
						return { onDuplicateKeyUpdate: async () => undefined };
					},
				}),
				select: () => ({
					from: () => ({
						where: () => ({
							limit: () => ({ for: async () => [{ registrations: 0 }] }),
						}),
					}),
				}),
				update: () => ({ set: () => ({ where: async () => undefined }) }),
			}),
	}),
}));
vi.mock("@/lib/rate-limit", () => ({
	isRateLimited: async () => false,
	firewallRequestHeaders: () => new Headers(),
	RATE_LIMIT_IDS: {},
}));

import { isMcpRedirectUri, mcpRedirectUriMatches } from "@/lib/mcp-auth";
import {
	isMcpClientMetadataUrl,
	isPublicAddress,
	parseMcpClientMetadata,
} from "@/lib/mcp-client-metadata";
import {
	grantedMcpScopes,
	MCP_SCOPES,
	requestedMcpPermissions,
	requestedMcpScopes,
	storedMcpScopes,
} from "@/lib/mcp-scopes";

const clients: {
	client: string;
	redirectUris: string[];
	authorizeWith?: string;
	registration: Record<string, unknown>;
}[] = [
	{
		client: "Claude Code",
		redirectUris: ["http://localhost:53682/callback"],
		registration: {
			client_name: "Claude Code (cap)",
			grant_types: ["authorization_code", "refresh_token"],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
		},
	},
	{
		client: "claude.ai, Claude Desktop and mobile",
		redirectUris: ["https://claude.ai/api/mcp/auth_callback"],
		registration: {
			client_name: "Claude",
			grant_types: ["authorization_code", "refresh_token"],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
		},
	},
	{
		client: "Claude Desktop admin-managed connector",
		redirectUris: ["http://127.0.0.1:53280/callback"],
		registration: {
			client_name: "Claude Desktop (1.0.0)",
			grant_types: ["authorization_code", "refresh_token"],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
		},
	},
	{
		client: "Claude Desktop Code tab",
		redirectUris: ["claude://claude.ai/mcp-auth-callback/sdk"],
		registration: {
			client_name: "Claude Code",
			token_endpoint_auth_method: "none",
		},
	},
	{
		client: "ChatGPT",
		redirectUris: [
			"https://chatgpt.com/connector_platform_oauth_redirect",
			"https://chatgpt.com/connector/oauth/AbC123_-xYz",
		],
		registration: {
			client_name: "ChatGPT",
			grant_types: ["authorization_code", "refresh_token"],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
			scope: "caps:read",
		},
	},
	{
		client: "Codex CLI",
		redirectUris: ["http://127.0.0.1:49152/callback/Zq3-bW1_dXk9"],
		registration: {
			client_name: "Codex",
			grant_types: ["authorization_code", "refresh_token"],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
			application_type: "native",
		},
	},
	{
		client: "Cursor",
		redirectUris: [
			"cursor://anysphere.cursor-mcp/oauth/callback",
			"https://www.cursor.com/agents/mcp/oauth/callback",
			"http://localhost:8787/callback",
		],
		authorizeWith: "http://localhost:18787/callback",
		registration: {
			client_name: "Cursor",
			grant_types: ["authorization_code", "refresh_token"],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
			logo_uri: "https://cursor.com/favicon.ico",
		},
	},
	{
		client: "VS Code and GitHub Copilot",
		redirectUris: [
			"https://insiders.vscode.dev/redirect",
			"https://vscode.dev/redirect",
			"http://127.0.0.1/",
			"http://127.0.0.1:33418",
		],
		authorizeWith: "http://127.0.0.1:33418/",
		registration: {
			client_name: "Visual Studio Code",
			client_uri: "https://code.visualstudio.com",
			grant_types: [
				"authorization_code",
				"refresh_token",
				"urn:ietf:params:oauth:grant-type:device_code",
			],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
			application_type: "native",
			scope: "caps:read caps:comment",
		},
	},
	{
		client: "Gemini CLI",
		redirectUris: ["http://localhost:7777/oauth/callback"],
		registration: {
			client_name: "Gemini CLI MCP Client",
			grant_types: ["authorization_code", "refresh_token"],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
			scope: "",
		},
	},
	{
		client: "Windsurf",
		redirectUris: ["http://127.0.0.1:52111/oauth/callback"],
		registration: {
			client_name: "Windsurf",
			token_endpoint_auth_method: "none",
		},
	},
	{
		client: "grok.com",
		redirectUris: ["https://grok.com/connectors-oauth-exchange-code/"],
		registration: {
			client_name: "Grok",
			grant_types: ["authorization_code", "refresh_token"],
			response_types: ["code"],
			token_endpoint_auth_method: "none",
		},
	},
	{
		client: "Grok Bot",
		redirectUris: [
			"grokbot://mcp/oauth/callback",
			"http://localhost:8787/callback",
		],
		registration: { client_name: "Grok", token_endpoint_auth_method: "none" },
	},
	{
		client: "Antigravity",
		redirectUris: [
			"https://antigravity.google/oauth-callback",
			"https://antigravity.google.com/oauth/callback",
		],
		registration: { client_name: "Antigravity" },
	},
	{
		client: "Goose",
		redirectUris: ["http://127.0.0.1:61234", "http://127.0.0.1/oauth_callback"],
		authorizeWith: "http://127.0.0.1:61234/oauth_callback",
		registration: { client_name: "goose", application_type: "native" },
	},
	{
		client: "Zed",
		redirectUris: ["http://127.0.0.1:40123/callback"],
		registration: { client_name: "Zed", token_endpoint_auth_method: "none" },
	},
	{
		client: "Raycast",
		redirectUris: [
			"http://127.0.0.1/callback",
			"http://127.0.0.1:41000/callback",
		],
		registration: { client_name: "Raycast MCP Client" },
	},
];

describe("hosted MCP client compatibility", () => {
	beforeAll(() => {
		Object.assign(process.env, {
			WEB_URL: "https://cap.so",
			NEXTAUTH_URL: "https://cap.so",
			NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
			DATABASE_URL: "mysql://unused:unused@127.0.0.1:3306/unused",
			CAP_AWS_BUCKET: "synthetic",
			CAP_AWS_REGION: "us-east-1",
		});
	});

	it.each(clients)(
		"$client registers its real callback URLs",
		async ({ redirectUris, registration, authorizeWith }) => {
			for (const uri of redirectUris) expect(isMcpRedirectUri(uri)).toBe(true);
			const { POST } = await import("@/app/api/mcp/oauth/register/route");
			const response = await POST(
				new Request("https://cap.so/api/mcp/oauth/register", {
					method: "POST",
					headers: { "Content-Type": "application/json" },
					body: JSON.stringify({
						...registration,
						redirect_uris: redirectUris,
					}),
				}),
			);
			expect(response.status).toBe(201);
			expect(await response.json()).toMatchObject({
				redirect_uris: redirectUris,
				grant_types: ["authorization_code", "refresh_token"],
				response_types: ["code"],
				token_endpoint_auth_method: "none",
			});
			if (authorizeWith)
				expect(
					redirectUris.some((uri) => mcpRedirectUriMatches(uri, authorizeWith)),
				).toBe(true);
		},
	);

	it("matches loopback callbacks on any port but nothing else loosely", () => {
		expect(
			mcpRedirectUriMatches(
				"http://127.0.0.1/callback",
				"http://127.0.0.1:50123/callback",
			),
		).toBe(true);
		expect(
			mcpRedirectUriMatches(
				"http://localhost:8787/callback",
				"http://localhost:18787/callback",
			),
		).toBe(true);
		for (const [registeredUri, requested] of [
			["http://127.0.0.1/callback", "http://localhost:50123/callback"],
			["http://127.0.0.1/callback", "http://127.0.0.1:50123/other"],
			[
				"https://claude.ai/api/mcp/auth_callback",
				"https://claude.ai:8443/api/mcp/auth_callback",
			],
			[
				"https://grok.com/connectors-oauth-exchange-code/",
				"https://grok.com/connectors-oauth-exchange-code",
			],
		] as const)
			expect(mcpRedirectUriMatches(registeredUri, requested)).toBe(false);
	});

	it("rejects callbacks outside the native-app allowlist", () => {
		for (const uri of [
			"cursor://anysphere.cursor-mcp/oauth/callback/../steal",
			"cursor://attacker.example/oauth/callback",
			"vscode://attacker.example/callback",
			"grokbot://mcp/oauth/other",
			"http://192.168.1.10:8080/callback",
			"http://localhost:8787/callback#fragment",
			"javascript:alert(1)",
			"data:text/html,hi",
		])
			expect(isMcpRedirectUri(uri)).toBe(false);
	});

	it("accepts the live client metadata documents of the major clients", () => {
		const documents = [
			{
				client_id: "https://claude.ai/oauth/mcp-oauth-client-metadata",
				client_name: "Claude",
				redirect_uris: ["https://claude.ai/api/mcp/auth_callback"],
				grant_types: [
					"authorization_code",
					"refresh_token",
					"urn:ietf:params:oauth:grant-type:jwt-bearer",
				],
				response_types: ["code"],
				token_endpoint_auth_method: "none",
			},
			{
				client_id: "https://claude.ai/oauth/claude-code-client-metadata",
				client_name: "Claude Code",
				redirect_uris: [
					"http://localhost/callback",
					"http://127.0.0.1/callback",
				],
				token_endpoint_auth_method: "none",
			},
			{
				client_id: "https://chatgpt.com/oauth/client.json",
				client_name: "ChatGPT",
				redirect_uris: [
					"https://chatgpt.com/connector_platform_oauth_redirect",
				],
				token_endpoint_auth_method: "private_key_jwt",
				token_endpoint_auth_methods_supported: ["none", "private_key_jwt"],
				grant_types: ["authorization_code", "refresh_token"],
				response_types: ["code"],
			},
			{
				client_id: "https://chatgpt.com/oauth/codex/client.json",
				client_name: "Codex",
				redirect_uris: [
					"http://127.0.0.1/callback",
					"http://localhost/callback",
				],
				token_endpoint_auth_method: "none",
			},
			{
				client_id: "https://vscode.dev/oauth/client-metadata.json",
				client_name: "Visual Studio Code",
				redirect_uris: [
					"http://127.0.0.1:33418/",
					"https://vscode.dev/redirect",
				],
				token_endpoint_auth_method: "none",
			},
			{
				client_id: "https://cursor.com/oauth/mcp-client.json",
				client_name: "Cursor",
				redirect_uris: [
					"https://www.cursor.com/agents/mcp/oauth/callback",
					"https://www.cursor.com/bot/mcp/oauth/callback",
					"https://grok.com/connectors-oauth-exchange-code/",
					"http://localhost:8787/callback",
					"http://127.0.0.1:8787/callback",
				],
				token_endpoint_auth_method: "none",
			},
		];
		for (const document of documents) {
			expect(isMcpClientMetadataUrl(document.client_id)).toBe(true);
			expect(
				parseMcpClientMetadata(
					document.client_id,
					JSON.stringify(document),
					isMcpRedirectUri,
				),
			).toMatchObject({
				clientId: document.client_id,
				clientName: document.client_name,
				redirectUris: document.redirect_uris,
			});
		}
	});

	it("refuses unsafe or mismatched client metadata", () => {
		const url = "https://client.example/oauth/metadata.json";
		const valid = {
			client_id: url,
			redirect_uris: ["https://client.example/callback"],
		};
		expect(
			parseMcpClientMetadata(url, JSON.stringify(valid), isMcpRedirectUri),
		).not.toBeNull();
		for (const document of [
			{ ...valid, client_id: "https://other.example/oauth/metadata.json" },
			{ ...valid, redirect_uris: ["http://client.example/callback"] },
			{ ...valid, redirect_uris: [] },
			{ ...valid, token_endpoint_auth_method: "client_secret_basic" },
			{ ...valid, grant_types: ["client_credentials"] },
		])
			expect(
				parseMcpClientMetadata(url, JSON.stringify(document), isMcpRedirectUri),
			).toBeNull();
		expect(
			parseMcpClientMetadata(url, "not json", isMcpRedirectUri),
		).toBeNull();
		for (const clientId of [
			"http://client.example/metadata.json",
			"https://client.example/",
			"https://client.example:8443/metadata.json",
			"https://client.example/metadata.json?x=1",
			"https://127.0.0.1/metadata.json",
			"https://[::1]/metadata.json",
			"https://localhost/metadata.json",
			"https://user:pass@client.example/metadata.json",
			`https://client.example/${"a".repeat(120)}`,
		])
			expect(isMcpClientMetadataUrl(clientId)).toBe(false);
	});

	it("only fetches client metadata from public addresses", () => {
		for (const address of ["104.18.32.47", "2606:4700::6810:202f"])
			expect(isPublicAddress(address)).toBe(true);
		for (const address of [
			"127.0.0.1",
			"10.1.2.3",
			"172.20.0.1",
			"192.168.1.1",
			"169.254.169.254",
			"100.64.0.1",
			"0.0.0.0",
			"::1",
			"fd00::1",
			"fe80::1",
			"::ffff:127.0.0.1",
			"not-an-ip",
		])
			expect(isPublicAddress(address)).toBe(false);
	});

	it("keeps read access, drops unknown scopes, and defaults old grants to read", () => {
		expect(requestedMcpScopes(null)).toEqual([...MCP_SCOPES]);
		expect(requestedMcpScopes("")).toEqual([...MCP_SCOPES]);
		expect(requestedMcpScopes("caps:write offline_access openid")).toEqual([
			"caps:read",
			"caps:write",
		]);
		expect(
			grantedMcpScopes(
				requestedMcpScopes("library:read caps:write caps:comment caps:delete"),
				["comment", "delete", "billing"],
			),
		).toEqual(["caps:read", "library:read", "caps:comment", "caps:delete"]);
		expect(
			requestedMcpPermissions(requestedMcpScopes(null)).map((permission) => [
				permission.id,
				permission.checked,
			]),
		).toEqual([
			["read", true],
			["comment", true],
			["edit", true],
			["upload", true],
			["organize", true],
			["process", true],
			["analytics", true],
			["notifications", true],
			["delete", false],
			["manage", false],
		]);
		expect(
			requestedMcpPermissions(requestedMcpScopes("caps:read")).map(
				(permission) => permission.id,
			),
		).toEqual(["read"]);
		expect(storedMcpScopes("caps:read")).toEqual(["caps:read"]);
		expect(storedMcpScopes("")).toEqual(["caps:read"]);
		expect(storedMcpScopes("caps:read developer:secrets caps:process")).toEqual(
			["caps:read", "caps:process"],
		);
	});
});
