export const MCP_SCOPES = [
	"caps:read",
	"caps:comment",
	"caps:write",
	"library:read",
	"library:write",
	"caps:process",
	"analytics:read",
] as const;

export type McpScope = (typeof MCP_SCOPES)[number];

export const MCP_SCOPE_DESCRIPTIONS: Record<McpScope, string> = {
	"caps:read":
		"Find and read recordings you can see, with summaries, transcripts and comments",
	"caps:comment": "Post comments and replies",
	"caps:write":
		"Rename recordings and change their sharing and viewer settings",
	"library:read": "See your organizations, spaces and folders",
	"library:write": "Move your recordings between folders and spaces",
	"caps:process": "Start transcript and AI processing",
	"analytics:read": "Read view counts and analytics",
};

const known = new Set<string>(MCP_SCOPES);

export const isMcpScope = (value: string): value is McpScope =>
	known.has(value);

const ordered = (scopes: Iterable<string>) => {
	const set = new Set(scopes);
	return MCP_SCOPES.filter((scope) => scope === "caps:read" || set.has(scope));
};

export const requestedMcpScopes = (value: string | null | undefined) =>
	value === null || value === undefined || value.trim() === ""
		? [...MCP_SCOPES]
		: ordered(value.trim().split(/\s+/));

export const grantedMcpScopes = (
	requested: readonly McpScope[],
	approved: Iterable<string>,
) => {
	const approvedSet = new Set(approved);
	return ordered(requested.filter((scope) => approvedSet.has(scope)));
};

export const storedMcpScopes = (value: string | null | undefined) =>
	ordered((value ?? "").split(" ").filter(isMcpScope));

export const formatMcpScopes = (scopes: readonly McpScope[]) =>
	scopes.join(" ");
