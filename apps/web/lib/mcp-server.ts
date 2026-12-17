import "server-only";

import type { User } from "@cap/web-domain";
import {
	RESOURCE_MIME_TYPE,
	registerAppResource,
	registerAppTool,
} from "@modelcontextprotocol/ext-apps/server";
import {
	acceptedContent,
	createMcpHandler,
	fromJsonSchema,
	inputRequired,
	McpServer,
} from "@modelcontextprotocol/server";
import { McpAgentApiError, type McpAgentCaller } from "./mcp-agent-api";
import type { McpScope } from "./mcp-scopes";
import { mcpToolFailure, mcpToolResult, mcpTools } from "./mcp-tools";

const cardUri = "ui://cap/recording-card.html";
const readOnly = {
	readOnlyHint: true,
	destructiveHint: false,
	idempotentHint: true,
	openWorldHint: false,
};

const result = (value: Record<string, unknown>) => ({
	content: [{ type: "text" as const, text: JSON.stringify(value) }],
	structuredContent: value,
});

const failure = (error: unknown) => ({
	content: [
		{
			type: "text" as const,
			text:
				error instanceof Error &&
				/^(Invalid cursor|Search must|Query must)/.test(error.message)
					? error.message
					: "Cap could not complete this request",
		},
	],
	isError: true,
});

const canElicit = (envelope: unknown) => {
	const capabilities = (envelope as Record<string, unknown> | undefined)?.[
		"io.modelcontextprotocol/clientCapabilities"
	] as { elicitation?: unknown } | undefined;
	return Boolean(capabilities?.elicitation);
};

export const createCapMcpServer = (
	userId: User.UserId,
	scopes: readonly McpScope[] = ["caps:read"],
	caller?: McpAgentCaller,
) => {
	const server = new McpServer({ name: "Cap", version: "1.1.0" });
	server.registerTool(
		"caps_list",
		{
			title: "List Cap recordings",
			description:
				"Find recordings in your owned Cap library by title. Returns up to 20 recordings and a cursor for the next page.",
			inputSchema: fromJsonSchema<{ search?: string; cursor?: string }>({
				type: "object",
				properties: {
					search: { type: "string", maxLength: 80 },
					cursor: { type: "string", maxLength: 1_024 },
				},
				additionalProperties: false,
			}),
			annotations: { ...readOnly, title: "List Cap recordings" },
		},
		async (input) => {
			try {
				const { listMcpCaps } = await import("./mcp-data");
				return result(await listMcpCaps(userId, input));
			} catch (error) {
				return failure(error);
			}
		},
	);
	server.registerTool(
		"caps_get",
		{
			title: "Get a Cap recording",
			description:
				"Get title, duration, status, and share URL for one recording you own.",
			inputSchema: fromJsonSchema<{ id: string }>({
				type: "object",
				properties: { id: { type: "string", minLength: 5, maxLength: 128 } },
				required: ["id"],
				additionalProperties: false,
			}),
			annotations: { ...readOnly, title: "Get a Cap recording" },
		},
		async ({ id }) => {
			try {
				const { getMcpCap } = await import("./mcp-data");
				const cap = await getMcpCap(userId, id);
				return cap ? result(cap) : failure(new Error("Cap not found"));
			} catch (error) {
				return failure(error);
			}
		},
	);
	registerAppTool(
		server,
		"caps_context",
		{
			title: "Read a Cap recording",
			description:
				"Read the summary and up to 30 timestamped transcript cues from one recording you own. Optional query filters cues in that recording.",
			inputSchema: fromJsonSchema<{ id: string; query?: string }>({
				type: "object",
				properties: {
					id: { type: "string", minLength: 5, maxLength: 128 },
					query: { type: "string", maxLength: 80 },
				},
				required: ["id"],
				additionalProperties: false,
			}),
			annotations: { ...readOnly, title: "Read a Cap recording" },
			_meta: { ui: { resourceUri: cardUri }, "openai/outputTemplate": cardUri },
		},
		async ({ id, query }) => {
			try {
				const { getMcpCapContext } = await import("./mcp-data");
				const context = await getMcpCapContext(userId, id, query);
				return context ? result(context) : failure(new Error("Cap not found"));
			} catch (error) {
				return failure(error);
			}
		},
	);
	const granted = new Set(scopes);
	for (const tool of mcpTools) {
		if (!granted.has(tool.scope)) continue;
		server.registerTool(
			tool.name,
			{
				title: tool.title,
				description: tool.description,
				inputSchema: fromJsonSchema<Record<string, unknown>>(tool.inputSchema),
				annotations: { ...tool.annotations, title: tool.title },
				...(tool.meta ? { _meta: tool.meta } : {}),
			},
			async (input, ctx) => {
				if (!caller) return mcpToolFailure(new Error("Missing Cap user"));
				if (tool.kind === "remove" && canElicit(ctx.mcpReq.envelope)) {
					const responses = ctx.mcpReq.inputResponses;
					if (!responses?.approve)
						return inputRequired({
							inputRequests: {
								approve: inputRequired.elicit({
									message: `${tool.title}? This cannot be undone.`,
									requestedSchema: {
										type: "object",
										properties: {
											approve: { type: "boolean", title: "Approve" },
										},
										required: ["approve"],
									},
								}),
							},
						});
					if (acceptedContent(responses, "approve")?.approve !== true)
						return mcpToolFailure(
							new McpAgentApiError(
								400,
								"DECLINED",
								"The user did not approve this",
							),
						);
				}
				try {
					return mcpToolResult(await tool.run(caller, input));
				} catch (error) {
					return mcpToolFailure(error);
				}
			},
		);
	}
	registerAppResource(server, "Cap recording card", cardUri, {}, async () => {
		const { default: card } = await import("./mcp-card-html.json");
		return {
			contents: [
				{ uri: cardUri, mimeType: RESOURCE_MIME_TYPE, text: card.html },
			],
		};
	});
	return server;
};

export const capMcpHandler = createMcpHandler(
	({ authInfo }) => {
		const userId = authInfo?.extra?.userId;
		if (typeof userId !== "string") throw new Error("Missing Cap user");
		const caller = authInfo?.extra?.caller as McpAgentCaller | undefined;
		return createCapMcpServer(
			userId as User.UserId,
			(authInfo?.scopes ?? ["caps:read"]) as McpScope[],
			caller,
		);
	},
	{ maxSubscriptions: 0 },
);
