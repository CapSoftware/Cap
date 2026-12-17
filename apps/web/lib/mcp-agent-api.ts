import "server-only";

import { createHash, randomUUID } from "node:crypto";
import { withInProcessAgentPrincipal } from "@cap/web-backend";
import type { Agent, Organisation, User } from "@cap/web-domain";
import { firewallRequestHeaders } from "@/lib/rate-limit";
import { mcpIssuer } from "./mcp-auth";

export type McpAgentCaller = {
	userId: string;
	email: string;
	activeOrganizationId: string | null;
	tokenId: string;
	expiresAt: Date;
	headers: Headers;
};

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

const agentApi = async () => {
	const route = await import("@/app/api/v1/[...route]/route");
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

const canonical = (value: unknown): unknown =>
	Array.isArray(value)
		? value.map(canonical)
		: value && typeof value === "object"
			? Object.fromEntries(
					Object.keys(value)
						.sort()
						.map((key) => [
							key,
							canonical((value as Record<string, unknown>)[key]),
						]),
				)
			: value;

// A repeated create (a client retrying after a lost response) must replay the
// first result instead of running twice, so its key is derived from the call.
// Overwrites keep a fresh key: setting A, then B, then A again must apply A.
export const replayKey = (
	tokenId: string,
	method: AgentMethod,
	path: string,
	body: unknown,
) =>
	`mcp.${createHash("sha256")
		.update(
			`${tokenId}\n${method}\n${path}\n${JSON.stringify(canonical(body ?? {}))}`,
		)
		.digest("hex")}`;

export const callAgentApi = async <T>(
	caller: McpAgentCaller,
	scopes: readonly Agent.AgentScope[],
	method: AgentMethod,
	path: string,
	options: {
		body?: Record<string, unknown>;
		confirmed?: boolean;
		replayable?: boolean;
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
		headers.set(
			"Idempotency-Key",
			options.replayable
				? replayKey(caller.tokenId, method, path, body)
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
			scopes: new Set(scopes),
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
