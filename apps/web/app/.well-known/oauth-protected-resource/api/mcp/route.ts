import { mcpIssuer, mcpResource } from "@/lib/mcp-auth";
import { MCP_SCOPES } from "@/lib/mcp-scopes";

export const runtime = "nodejs";

export function GET() {
	return Response.json(
		{
			resource: mcpResource(),
			authorization_servers: [mcpIssuer()],
			scopes_supported: MCP_SCOPES,
			bearer_methods_supported: ["header"],
		},
		{ headers: { "Cache-Control": "public, max-age=300" } },
	);
}
