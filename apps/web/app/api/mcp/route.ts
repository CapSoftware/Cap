import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiGroup,
} from "@effect/platform";
import { Layer } from "effect";
import { preloadAgentApi } from "@/lib/mcp-agent-api";
import {
	authenticateMcpBearer,
	mcpIssuer,
	mcpProtectedResourceMetadataUrl,
	mcpResource,
} from "@/lib/mcp-auth";
import { mcpApiToHandler, mcpRequest } from "@/lib/mcp-effect";
import { readMcpBody } from "@/lib/mcp-http";
import { formatMcpScopes, MCP_SCOPES, type McpScope } from "@/lib/mcp-scopes";
import { capMcpHandler } from "@/lib/mcp-server";
import { mcpToolScopes } from "@/lib/mcp-tools";

export const runtime = "nodejs";
export const dynamic = "force-dynamic";
export const maxDuration = 300;

const allowedOrigins = () =>
	new Set([
		mcpIssuer(),
		"https://chatgpt.com",
		"https://claude.ai",
		"https://muse.ai",
		"https://grok.com",
	]);

// A self-hosted Next server builds request.url from the address it listens on,
// such as https://0.0.0.0:3000. Only the headers hold the host the client used.
const isIssuerHost = (request: Request) => {
	const issuer = new URL(mcpIssuer());
	const host = (
		request.headers.get("x-forwarded-host") ??
		request.headers.get("host") ??
		new URL(request.url).host
	)
		.split(",")[0]
		?.trim();
	try {
		return new URL(`${issuer.protocol}//${host}`).host === issuer.host;
	} catch {
		return false;
	}
};

const corsHeaders = (request: Request) => {
	const origin = request.headers.get("origin");
	if (!origin || !allowedOrigins().has(origin)) return new Headers();
	return new Headers({
		"Access-Control-Allow-Origin": origin,
		"Access-Control-Allow-Methods": "POST, OPTIONS",
		"Access-Control-Allow-Headers":
			"Authorization, Content-Type, MCP-Protocol-Version, Mcp-Method, Mcp-Name",
		"Access-Control-Expose-Headers":
			"Mcp-Session-Id, MCP-Protocol-Version, WWW-Authenticate",
		Vary: "Origin",
	});
};

const respond = (request: Request, response: Response) => {
	const headers = new Headers(response.headers);
	for (const [key, value] of corsHeaders(request)) headers.set(key, value);
	headers.set("Cache-Control", "no-store");
	return new Response(response.body, { status: response.status, headers });
};

const challenge = (request: Request) =>
	respond(
		request,
		Response.json(
			{ error: "invalid_token" },
			{
				status: 401,
				headers: {
					"WWW-Authenticate": `Bearer resource_metadata="${mcpProtectedResourceMetadataUrl()}", scope="${formatMcpScopes(MCP_SCOPES)}"`,
				},
			},
		),
	);

const missingScope = (body: Uint8Array, granted: readonly McpScope[]) => {
	let payload: unknown;
	try {
		payload = JSON.parse(new TextDecoder().decode(body));
	} catch {
		return null;
	}
	for (const message of Array.isArray(payload) ? payload : [payload]) {
		if (!message || typeof message !== "object") continue;
		const { method, params } = message as {
			method?: unknown;
			params?: { name?: unknown };
		};
		if (method !== "tools/call" || typeof params?.name !== "string") continue;
		const required = Object.hasOwn(mcpToolScopes, params.name)
			? mcpToolScopes[params.name]
			: undefined;
		if (required && !granted.includes(required)) return required;
	}
	return null;
};

const insufficientScope = (
	request: Request,
	granted: readonly McpScope[],
	required: McpScope,
) =>
	respond(
		request,
		Response.json(
			{ error: "insufficient_scope" },
			{
				status: 403,
				headers: {
					"WWW-Authenticate": `Bearer error="insufficient_scope", scope="${formatMcpScopes([...granted, required])}", resource_metadata="${mcpProtectedResourceMetadataUrl()}"`,
				},
			},
		),
	);

async function handleOptions(request: Request) {
	const origin = request.headers.get("origin");
	if (origin && !allowedOrigins().has(origin))
		return new Response(null, { status: 403 });
	return respond(request, new Response(null, { status: 204 }));
}

async function handlePost(request: Request) {
	const origin = request.headers.get("origin");
	if (origin && !allowedOrigins().has(origin))
		return new Response(null, { status: 403 });
	if (!isIssuerHost(request)) return new Response(null, { status: 421 });
	const authorization = request.headers.get("authorization");
	const principal = await authenticateMcpBearer(authorization);
	if (!principal) return challenge(request);
	preloadAgentApi();
	if (
		request.headers.get("content-type")?.split(";")[0] !== "application/json"
	) {
		return respond(
			request,
			new Response("Expected application/json", { status: 415 }),
		);
	}
	const body = await readMcpBody(request, 524_288);
	if (!body)
		return respond(
			request,
			new Response("Request body too large", { status: 413 }),
		);
	const token = authorization?.split(" ")[1];
	if (!token) return challenge(request);
	const required = missingScope(body, principal.scopes);
	if (required) return insufficientScope(request, principal.scopes, required);
	const forwarded = new Request(request.url, {
		method: "POST",
		headers: request.headers,
		body,
	});
	const response = await capMcpHandler.fetch(forwarded, {
		authInfo: {
			token,
			clientId: principal.clientId,
			scopes: principal.scopes,
			resource: new URL(mcpResource()),
			extra: {
				userId: principal.userId,
				caller: {
					userId: principal.userId,
					email: principal.email,
					activeOrganizationId: principal.activeOrganizationId,
					tokenId: principal.tokenId,
					expiresAt: principal.expiresAt,
					headers: request.headers,
					scopes: principal.scopes,
				},
			},
		},
	});
	return respond(request, response);
}

async function handleGet(request: Request) {
	const origin = request.headers.get("origin");
	if (origin && !allowedOrigins().has(origin))
		return new Response(null, { status: 403 });
	const principal = await authenticateMcpBearer(
		request.headers.get("authorization"),
	);
	if (!principal) return challenge(request);
	return respond(
		request,
		new Response("Stateless MCP endpoint", { status: 405 }),
	);
}

class Api extends HttpApi.make("CapMcpTransportApi").add(
	HttpApiGroup.make("root")
		.add(HttpApiEndpoint.options("options")`/api/mcp`)
		.add(HttpApiEndpoint.post("post")`/api/mcp`)
		.add(HttpApiEndpoint.get("get")`/api/mcp`),
) {}

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			handlers
				.handle("options", () => mcpRequest(handleOptions))
				.handle("post", () => mcpRequest(handlePost))
				.handle("get", () => mcpRequest(handleGet)),
		),
	),
);

const handler = mcpApiToHandler(ApiLive);

export const OPTIONS = handler;
export const POST = handler;
export const GET = handler;
