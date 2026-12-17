export const MCP_SCOPES = [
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
] as const;

export type McpScope = (typeof MCP_SCOPES)[number];

export type McpPermission = {
	id: string;
	label: string;
	scopes: readonly McpScope[];
	checked: boolean;
	fixed?: boolean;
};

export const MCP_PERMISSIONS: readonly McpPermission[] = [
	{
		id: "read",
		label: "Read your recordings and library",
		scopes: ["caps:read", "library:read", "organizations:read", "profile:read"],
		checked: true,
		fixed: true,
	},
	{
		id: "comment",
		label: "Comment and react",
		scopes: ["caps:comment"],
		checked: true,
	},
	{
		id: "edit",
		label: "Edit recordings and transcripts",
		scopes: ["caps:write"],
		checked: true,
	},
	{
		id: "upload",
		label: "Upload and import videos",
		scopes: ["caps:upload"],
		checked: true,
	},
	{
		id: "organize",
		label: "Organize your library",
		scopes: ["library:write"],
		checked: true,
	},
	{
		id: "process",
		label: "Start transcript and AI processing",
		scopes: ["caps:process"],
		checked: true,
	},
	{
		id: "analytics",
		label: "See view analytics",
		scopes: ["analytics:read"],
		checked: true,
	},
	{
		id: "notifications",
		label: "Read and manage notifications",
		scopes: ["notifications:read", "notifications:write"],
		checked: true,
	},
	{
		id: "delete",
		label: "Delete recordings",
		scopes: ["caps:delete"],
		checked: false,
	},
	{
		id: "manage",
		label: "Manage your organization",
		scopes: ["organizations:manage", "organizations:members"],
		checked: false,
	},
];

const known = new Set<string>(MCP_SCOPES);

export const isMcpScope = (value: string): value is McpScope =>
	known.has(value);

const ordered = (scopes: Iterable<string>) => {
	const set = new Set(scopes);
	return MCP_SCOPES.filter((scope) => scope === "caps:read" || set.has(scope));
};

const permissionOf = (scope: McpScope) =>
	MCP_PERMISSIONS.find((permission) => permission.scopes.includes(scope));

export const requestedMcpScopes = (value: string | null | undefined) =>
	value === null || value === undefined || value.trim() === ""
		? [...MCP_SCOPES]
		: ordered(value.trim().split(/\s+/));

export const requestedMcpPermissions = (requested: readonly McpScope[]) =>
	MCP_PERMISSIONS.filter((permission) =>
		permission.scopes.some((scope) => requested.includes(scope)),
	);

export const grantedMcpScopes = (
	requested: readonly McpScope[],
	approvedPermissions: Iterable<string>,
) => {
	const approved = new Set(approvedPermissions);
	return ordered(
		requested.filter((scope) => {
			const permission = permissionOf(scope);
			return permission?.fixed === true || approved.has(permission?.id ?? "");
		}),
	);
};

export const storedMcpScopes = (value: string | null | undefined) =>
	ordered((value ?? "").split(" ").filter(isMcpScope));

export const formatMcpScopes = (scopes: readonly McpScope[]) =>
	scopes.join(" ");
