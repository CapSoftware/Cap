import "server-only";

import {
	callAgentApi,
	McpAgentApiError,
	type McpAgentCaller,
} from "./mcp-agent-api";
import { mcpIssuer } from "./mcp-auth";
import type { McpScope } from "./mcp-scopes";

type Json = Record<string, unknown>;
type Annotations = {
	readOnlyHint: boolean;
	destructiveHint: boolean;
	idempotentHint: boolean;
	openWorldHint: boolean;
};

export type McpToolDefinition = {
	name: string;
	scope: McpScope;
	title: string;
	description: string;
	inputSchema: Json;
	annotations: Annotations;
	run: (caller: McpAgentCaller, input: Json) => Promise<Json>;
};

const read: Annotations = {
	readOnlyHint: true,
	destructiveHint: false,
	idempotentHint: true,
	openWorldHint: false,
};
const add: Annotations = {
	readOnlyHint: false,
	destructiveHint: false,
	idempotentHint: false,
	openWorldHint: false,
};
const overwrite: Annotations = {
	readOnlyHint: false,
	destructiveHint: true,
	idempotentHint: true,
	openWorldHint: false,
};

const id = { type: "string", minLength: 5, maxLength: 128 };
const object = (properties: Json, required: string[] = []) => ({
	type: "object",
	properties,
	required,
	additionalProperties: false,
});
const change = (properties: Json, required: string[]) =>
	object(
		{
			...properties,
			confirmed: {
				type: "boolean",
				const: true,
				description: "True only after the user approved this exact change",
			},
		},
		[...required, "confirmed"],
	);
const approved = (input: Json) => input.confirmed === true;
const confirmFirst =
	" Only call after the user approves it, with confirmed true.";

const segment = (value: unknown) => encodeURIComponent(String(value));
const query = (values: Record<string, unknown>) => {
	const params = new URLSearchParams();
	for (const [key, value] of Object.entries(values))
		if (typeof value === "string" && value.length > 0) params.set(key, value);
	const text = params.toString();
	return text ? `?${text}` : "";
};

const strip = (value: unknown): unknown => {
	if (Array.isArray(value)) return value.map(strip);
	if (!value || typeof value !== "object") return value;
	return Object.fromEntries(
		Object.entries(value)
			.filter(([key]) => key !== "capabilities" && key !== "requestId")
			.map(([key, entry]) => [key, strip(entry)]),
	);
};

type Cap = {
	id: string;
	title: string;
	shareUrl: string;
	createdAt: string;
	durationMs: number | null;
	owner: { name: string | null };
	access: "owned" | "shared";
	organizationId: string;
	folderId: string | null;
	sharing: { public: boolean };
	status: { transcript?: { status?: string } };
};

type Context = {
	cap: Cap;
	summary: { value: string | null; status: string };
	chapters: {
		value: { title: string; startMs: number }[] | null;
	};
	transcript: { status: string; text: string | null };
	comments: {
		status: string;
		value:
			| {
					id: string;
					content: string;
					timestampMs: number | null;
					parentCommentId: string | null;
					createdAt: string;
					author: { name: string | null };
			  }[]
			| null;
	};
};

const maxFetchText = 200_000;

const timestamp = (ms: number) => {
	const seconds = Math.floor(ms / 1_000);
	return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
};

export const mcpTools: McpToolDefinition[] = [
	{
		name: "search",
		scope: "caps:read",
		title: "Search Cap recordings",
		description:
			"Search recordings you own or that are shared with you, by title. Returns ids for fetch.",
		inputSchema: object({ query: { type: "string", maxLength: 200 } }, [
			"query",
		]),
		annotations: read,
		run: async (caller, input) => {
			const result = await callAgentApi<{ caps: Cap[] }>(
				caller,
				["caps:read"],
				"GET",
				`/caps${query({ scope: "all", limit: "20", search: String(input.query ?? "").trim() })}`,
			);
			return {
				results: result.caps.map((cap) => ({
					id: cap.id,
					title: cap.title,
					url: cap.shareUrl,
				})),
			};
		},
	},
	{
		name: "fetch",
		scope: "caps:read",
		title: "Fetch a Cap recording",
		description:
			"Get the full text of one recording: title, summary, chapters and transcript.",
		inputSchema: object({ id }, ["id"]),
		annotations: read,
		run: async (caller, input) => {
			const context = await callAgentApi<Context>(
				caller,
				["caps:read"],
				"GET",
				`/caps/${segment(input.id)}/context`,
			);
			const parts = [context.cap.title];
			if (context.summary.value)
				parts.push(`Summary\n${context.summary.value}`);
			if (context.chapters.value?.length)
				parts.push(
					`Chapters\n${context.chapters.value
						.map((chapter) => `${timestamp(chapter.startMs)} ${chapter.title}`)
						.join("\n")}`,
				);
			if (context.transcript.text)
				parts.push(`Transcript\n${context.transcript.text}`);
			return {
				id: context.cap.id,
				title: context.cap.title,
				text: parts.join("\n\n").slice(0, maxFetchText),
				url: context.cap.shareUrl,
				metadata: {
					createdAt: context.cap.createdAt,
					durationMs: context.cap.durationMs,
					owner: context.cap.owner.name,
					transcript: context.transcript.status,
				},
			};
		},
	},
	{
		name: "caps_comments",
		scope: "caps:read",
		title: "Read Cap comments",
		description:
			"Read the comments and replies on a recording you can see, oldest first.",
		inputSchema: object({ id }, ["id"]),
		annotations: read,
		run: async (caller, input) => {
			const context = await callAgentApi<Context>(
				caller,
				["caps:read"],
				"GET",
				`/caps/${segment(input.id)}/context`,
			);
			const comments = context.comments.value ?? [];
			return {
				id: context.cap.id,
				status: context.comments.status,
				total: comments.length,
				comments: comments.slice(0, 200).map((comment) => ({
					id: comment.id,
					content: comment.content,
					timestampMs: comment.timestampMs,
					parentCommentId: comment.parentCommentId,
					author: comment.author.name,
					createdAt: comment.createdAt,
				})),
			};
		},
	},
	{
		name: "caps_comment",
		scope: "caps:comment",
		title: "Comment on a Cap",
		description: `Post a comment on a recording as the signed-in user. Optional timestampMs pins it to a moment.${confirmFirst}`,
		inputSchema: change(
			{
				id,
				content: { type: "string", minLength: 1, maxLength: 5_000 },
				timestampMs: { type: "integer", minimum: 0 },
			},
			["id", "content"],
		),
		annotations: add,
		run: async (caller, input) =>
			callAgentApi(
				caller,
				["caps:read", "caps:comment"],
				"POST",
				`/caps/${segment(input.id)}/comments`,
				{
					content: input.content,
					timestampMs: input.timestampMs ?? null,
				},
				approved(input),
			),
	},
	{
		name: "caps_reply",
		scope: "caps:comment",
		title: "Reply to a Cap comment",
		description: `Reply to a comment on a recording as the signed-in user.${confirmFirst}`,
		inputSchema: change(
			{
				id,
				commentId: { type: "string", minLength: 1, maxLength: 128 },
				content: { type: "string", minLength: 1, maxLength: 5_000 },
			},
			["id", "commentId", "content"],
		),
		annotations: add,
		run: async (caller, input) =>
			callAgentApi(
				caller,
				["caps:read", "caps:comment"],
				"POST",
				`/caps/${segment(input.id)}/comments/${segment(input.commentId)}/replies`,
				{ content: input.content, timestampMs: null },
				approved(input),
			),
	},
	{
		name: "caps_update_title",
		scope: "caps:write",
		title: "Rename a Cap",
		description: `Change the title of a recording you can edit.${confirmFirst}`,
		inputSchema: change(
			{ id, title: { type: "string", minLength: 1, maxLength: 200 } },
			["id", "title"],
		),
		annotations: overwrite,
		run: async (caller, input) =>
			callAgentApi(
				caller,
				["caps:read", "caps:write"],
				"PATCH",
				`/caps/${segment(input.id)}`,
				{
					title: input.title,
				},
				approved(input),
			),
	},
	{
		name: "caps_set_visibility",
		scope: "caps:write",
		title: "Set Cap visibility",
		description: `Make a recording's share link public (anyone with the link) or private.${confirmFirst}`,
		inputSchema: change({ id, public: { type: "boolean" } }, ["id", "public"]),
		annotations: overwrite,
		run: async (caller, input) =>
			callAgentApi(
				caller,
				["caps:read", "caps:write"],
				"PATCH",
				`/caps/${segment(input.id)}`,
				{
					public: input.public,
				},
				approved(input),
			),
	},
	{
		name: "caps_settings_update",
		scope: "caps:write",
		title: "Update Cap viewer settings",
		description: `Turn viewer features on or off for one recording. true hides the feature, null inherits.${confirmFirst}`,
		inputSchema: change(
			{
				id,
				disableComments: { type: ["boolean", "null"] },
				disableReactions: { type: ["boolean", "null"] },
				disableTranscript: { type: ["boolean", "null"] },
				disableCaptions: { type: ["boolean", "null"] },
				disableSummary: { type: ["boolean", "null"] },
				disableChapters: { type: ["boolean", "null"] },
				defaultPlaybackSpeed: {
					type: ["number", "null"],
					minimum: 0.25,
					maximum: 4,
				},
			},
			["id"],
		),
		annotations: overwrite,
		run: async (caller, { id: capId, confirmed, ...settings }) => {
			if (Object.keys(settings).length === 0)
				throw new McpAgentApiError(
					400,
					"INVALID_REQUEST",
					"Provide at least one setting",
				);
			return callAgentApi(
				caller,
				["caps:read", "caps:write"],
				"PATCH",
				`/caps/${segment(capId)}/settings`,
				settings,
				confirmed === true,
			);
		},
	},
	{
		name: "organizations_list",
		scope: "library:read",
		title: "List Cap organizations",
		description: "List the organizations you belong to, with your role.",
		inputSchema: object({}),
		annotations: read,
		run: async (caller) => {
			const result = await callAgentApi<{
				organizations: { id: string; name: string; role: string }[];
			}>(caller, ["organizations:read"], "GET", "/organizations");
			return {
				organizations: result.organizations.map((organization) => ({
					id: organization.id,
					name: organization.name,
					role: organization.role,
				})),
			};
		},
	},
	{
		name: "spaces_list",
		scope: "library:read",
		title: "List Cap spaces",
		description: "List the spaces you can see in an organization.",
		inputSchema: object({ organizationId: id }, ["organizationId"]),
		annotations: read,
		run: async (caller, input) => {
			const result = await callAgentApi<{
				spaces: {
					id: string;
					name: string;
					description: string | null;
					privacy: string;
					role: string | null;
					counts: { caps: number };
				}[];
			}>(
				caller,
				["library:read"],
				"GET",
				`/organizations/${segment(input.organizationId)}/spaces`,
			);
			return {
				spaces: result.spaces.map((space) => ({
					id: space.id,
					name: space.name,
					description: space.description,
					privacy: space.privacy,
					role: space.role,
					caps: space.counts.caps,
				})),
			};
		},
	},
	{
		name: "folders_list",
		scope: "library:read",
		title: "List Cap folders",
		description:
			"List folders. No spaceId lists your personal folders, spaceId set to the organization id lists organization folders, and a space id lists that space's folders.",
		inputSchema: object(
			{
				organizationId: id,
				spaceId: { type: "string", maxLength: 128 },
				parentId: { type: "string", maxLength: 128 },
			},
			["organizationId"],
		),
		annotations: read,
		run: async (caller, input) => {
			const result = await callAgentApi<{
				folders: {
					id: string;
					name: string;
					parentId: string | null;
					spaceId: string | null;
					public: boolean;
				}[];
			}>(
				caller,
				["library:read"],
				"GET",
				`/organizations/${segment(input.organizationId)}/folders${query({
					spaceId: input.spaceId,
					parentId: input.parentId,
				})}`,
			);
			return {
				folders: result.folders.map((folder) => ({
					id: folder.id,
					name: folder.name,
					parentId: folder.parentId,
					spaceId: folder.spaceId,
					public: folder.public,
				})),
			};
		},
	},
	{
		name: "caps_move",
		scope: "library:write",
		title: "Move a Cap",
		description: `Move a recording you own. Use container personal, organization or space to match where folders_list found the folder. folderId null moves it to the top level.${confirmFirst}`,
		inputSchema: change(
			{
				id,
				container: {
					type: "string",
					enum: ["personal", "organization", "space"],
				},
				organizationId: id,
				spaceId: { type: "string", maxLength: 128 },
				folderId: { type: ["string", "null"], maxLength: 128 },
			},
			["id", "container", "organizationId"],
		),
		annotations: overwrite,
		run: async (caller, input) =>
			callAgentApi(
				caller,
				["caps:read", "library:read", "library:write"],
				"PATCH",
				`/caps/${segment(input.id)}/location`,
				{
					container: input.container,
					organizationId: input.organizationId,
					spaceId: input.spaceId ?? null,
					folderId: input.folderId ?? null,
				},
				approved(input),
			),
	},
	{
		name: "caps_process",
		scope: "caps:process",
		title: "Process a Cap",
		description: `Start transcript or AI processing for a recording. retry redoes finished work.${confirmFirst}`,
		inputSchema: change(
			{
				id,
				target: { type: "string", enum: ["transcript", "ai", "all"] },
				retry: { type: "boolean" },
			},
			["id", "target"],
		),
		annotations: { ...overwrite, idempotentHint: false },
		run: async (caller, input) =>
			callAgentApi(
				caller,
				["caps:read", "caps:process"],
				"POST",
				`/caps/${segment(input.id)}/process`,
				{ target: input.target, retry: input.retry === true },
				approved(input),
			),
	},
	{
		name: "analytics_get",
		scope: "analytics:read",
		title: "Get Cap analytics",
		description:
			"Get view analytics for an organization, one of its spaces, or one recording over a day, week, month or year.",
		inputSchema: object(
			{
				organizationId: id,
				spaceId: { type: "string", maxLength: 128 },
				capId: { type: "string", maxLength: 128 },
				range: { type: "string", enum: ["day", "week", "month", "year"] },
			},
			["organizationId"],
		),
		annotations: read,
		run: async (caller, input) =>
			callAgentApi(
				caller,
				["analytics:read"],
				"GET",
				`/analytics${query({
					organizationId: input.organizationId,
					spaceId: input.spaceId,
					capId: input.capId,
					range: input.range ?? "month",
				})}`,
			),
	},
];

export const mcpToolScopes: Record<string, McpScope> = {
	caps_list: "caps:read",
	caps_get: "caps:read",
	caps_context: "caps:read",
	...Object.fromEntries(mcpTools.map((tool) => [tool.name, tool.scope])),
};

export const mcpToolResult = (value: unknown) => {
	const clean = strip(value) as Json;
	return {
		content: [{ type: "text" as const, text: JSON.stringify(clean) }],
		structuredContent: clean,
	};
};

const planMessage = () =>
	`This is not available on your current plan. See ${mcpIssuer()}/pricing`;

export const mcpToolFailure = (error: unknown) => {
	let text = "Cap could not complete this request";
	if (error instanceof McpAgentApiError) {
		if (
			/\b(plan|pro|upgrade|subscription|billing|checkout)\b/i.test(
				error.message,
			)
		)
			text = planMessage();
		else if (error.status < 500) text = error.message;
	}
	return { content: [{ type: "text" as const, text }], isError: true };
};
