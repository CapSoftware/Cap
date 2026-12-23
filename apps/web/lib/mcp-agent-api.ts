import "server-only";

import { randomUUID } from "node:crypto";
import { withInProcessAgentPrincipal } from "@cap/web-backend";
import type { Agent, Organisation, User } from "@cap/web-domain";
import { after } from "next/server";
import { firewallRequestHeaders } from "@/lib/rate-limit";
import { mcpIssuer } from "./mcp-auth";

export type McpAgentCaller = {
	userId: string;
	email: string;
	activeOrganizationId: string | null;
	tokenId: string;
	expiresAt: Date;
	headers: Headers;
	scopes: readonly string[];
};

export const isIdempotencyKey = (value: unknown): value is string =>
	typeof value === "string" && /^[A-Za-z0-9._-]{8,128}$/.test(value);

export class McpAgentApiError extends Error {
	constructor(
		readonly status: number,
		readonly code: string,
		message: string,
	) {
		super(message);
	}
}

export type AgentMethod = "GET" | "POST" | "PATCH" | "PUT" | "DELETE";

let agentRoute:
	| Promise<typeof import("@/app/api/v1/[...route]/route")>
	| undefined;

const loadAgentRoute = () => {
	agentRoute ??= import("@/app/api/v1/[...route]/route").catch((error) => {
		agentRoute = undefined;
		throw error;
	});
	return agentRoute;
};

// The v1 module is large, so a cold instance starts loading it once the first
// MCP response is sent, while the client is still on its way to a tool call.
export const preloadAgentApi = () => {
	if (agentRoute) return;
	try {
		after(() =>
			loadAgentRoute().then(
				() => undefined,
				() => undefined,
			),
		);
	} catch {}
};

const agentApi = async () => {
	const route = await loadAgentRoute();
	const handlers: Record<AgentMethod, (request: Request) => Promise<Response>> =
		{
			GET: route.GET,
			POST: route.POST,
			PATCH: route.PATCH,
			PUT: route.PUT,
			DELETE: route.DELETE,
		};
	return handlers;
};

export const callAgentApi = async <T>(
	caller: McpAgentCaller,
	scopes: readonly Agent.AgentScope[],
	method: AgentMethod,
	path: string,
	options: {
		body?: Record<string, unknown>;
		confirmed?: boolean;
		idempotencyKey?: unknown;
	} = {},
): Promise<T> => {
	if (method !== "GET" && options.confirmed !== true)
		throw new McpAgentApiError(
			400,
			"CONFIRMATION_REQUIRED",
			"Ask the user to approve this exact change, then call again with confirmed set to true",
		);
	const body = options.body;
	const headers = firewallRequestHeaders(caller.headers);
	headers.set("Accept", "application/json");
	if (method !== "GET") {
		headers.set("Content-Type", "application/json");
		if (
			options.idempotencyKey !== undefined &&
			!isIdempotencyKey(options.idempotencyKey)
		)
			throw new McpAgentApiError(
				400,
				"INVALID_REQUEST",
				"idempotencyKey must be 8 to 128 letters, digits, dots, dashes or underscores",
			);
		headers.set(
			"Idempotency-Key",
			isIdempotencyKey(options.idempotencyKey)
				? options.idempotencyKey
				: randomUUID(),
		);
		headers.set("X-Cap-Confirmation", "user");
	}
	const request = withInProcessAgentPrincipal(
		new Request(new URL(`/api/v1${path}`, mcpIssuer()), {
			method,
			headers,
			body:
				method === "GET" || method === "DELETE"
					? undefined
					: JSON.stringify(body ?? {}),
		}),
		{
			id: caller.userId as User.UserId,
			email: caller.email,
			activeOrganizationId:
				caller.activeOrganizationId as Organisation.OrganisationId,
			scopes: new Set(scopes.filter((scope) => caller.scopes.includes(scope))),
			tokenId: caller.tokenId,
			tokenKind: "mcp",
			expiresAt: caller.expiresAt,
		},
	);
	const handlers = await agentApi();
	const response = await handlers[method](request);
	const text = await response.text();
	let data: Record<string, unknown> | null = null;
	try {
		data = text ? (JSON.parse(text) as Record<string, unknown>) : null;
	} catch {
		data = null;
	}
	if (!response.ok) {
		throw new McpAgentApiError(
			response.status,
			typeof data?.code === "string" ? data.code : "REQUEST_FAILED",
			typeof data?.message === "string"
				? data.message
				: "Cap could not complete this request",
		);
	}
	return data as T;
};
