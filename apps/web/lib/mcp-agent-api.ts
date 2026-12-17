import "server-only";

import { randomUUID } from "node:crypto";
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

type Method = "GET" | "POST" | "PATCH";

const agentApi = async () => {
	const route = await import("@/app/api/v1/[...route]/route");
	return { GET: route.GET, POST: route.POST, PATCH: route.PATCH };
};

export const callAgentApi = async <T>(
	caller: McpAgentCaller,
	scopes: readonly Agent.AgentScope[],
	method: Method,
	path: string,
	body?: Record<string, unknown>,
	confirmed = false,
): Promise<T> => {
	if (method !== "GET" && !confirmed)
		throw new McpAgentApiError(
			400,
			"CONFIRMATION_REQUIRED",
			"Ask the user to approve this exact change, then call again with confirmed set to true",
		);
	const headers = firewallRequestHeaders(caller.headers);
	headers.set("Accept", "application/json");
	if (method !== "GET") {
		headers.set("Content-Type", "application/json");
		headers.set("Idempotency-Key", randomUUID());
		headers.set("X-Cap-Confirmation", "user");
	}
	const request = withInProcessAgentPrincipal(
		new Request(new URL(`/api/v1${path}`, mcpIssuer()), {
			method,
			headers,
			body: method === "GET" ? undefined : JSON.stringify(body ?? {}),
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
	const data = (await response.json().catch(() => null)) as Record<
		string,
		unknown
	> | null;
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
