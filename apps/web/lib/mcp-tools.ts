import "server-only";

import { type Agent, PublicCollection } from "@cap/web-domain";
import {
	type AgentMethod,
	callAgentApi,
	McpAgentApiError,
	type McpAgentCaller,
} from "./mcp-agent-api";
import { mcpIssuer } from "./mcp-auth";
import { importVideoFromUrl, limitVideoUploads } from "./mcp-import";
import { MCP_PERMISSIONS, type McpScope } from "./mcp-scopes";

type Json = Record<string, unknown>;
type Kind = "read" | "add" | "edit" | "remove";
type Annotations = {
	readOnlyHint: boolean;
	destructiveHint: boolean;
	idempotentHint: boolean;
	openWorldHint: false;
};

export type McpToolDefinition = {
	name: string;
	scope: McpScope;
	title: string;
	description: string;
	kind: Kind;
	inputSchema: Json;
	annotations: Annotations;
	meta?: Json;
	run: (caller: McpAgentCaller, input: Json) => Promise<Json>;
};

const annotationsFor = (kind: Kind, idempotent?: boolean): Annotations => ({
	readOnlyHint: kind === "read",
	destructiveHint: kind === "edit" || kind === "remove",
	idempotentHint: idempotent ?? kind !== "add",
	openWorldHint: false,
});

const confirmedProperty = {
	type: "boolean",
	const: true,
	description: "True only after the user approved this exact change",
};

const idempotencyKeyProperty = {
	type: "string",
	pattern: "^[A-Za-z0-9._-]{8,128}$",
	description:
		"Optional. Reuse the same value only when retrying this same request after an error",
};

const define = (tool: {
	name: string;
	scope: McpScope;
	title: string;
	description: string;
	kind: Kind;
	properties?: Json;
	required?: string[];
	idempotent?: boolean;
	meta?: Json;
	run: (caller: McpAgentCaller, input: Json) => Promise<unknown>;
}): McpToolDefinition => {
	const write = tool.kind !== "read";
	return {
		name: tool.name,
		scope: tool.scope,
		title: tool.title,
		kind: tool.kind,
		description: write
			? `${tool.description} Only call after the user approves it, with confirmed true.`
			: tool.description,
		inputSchema: {
			type: "object",
			properties: write
				? {
						...tool.properties,
						...(tool.kind === "add"
							? { idempotencyKey: idempotencyKeyProperty }
							: {}),
						confirmed: confirmedProperty,
					}
				: (tool.properties ?? {}),
			required: write
				? [...(tool.required ?? []), "confirmed"]
				: (tool.required ?? []),
			additionalProperties: false,
		},
		annotations: annotationsFor(tool.kind, tool.idempotent),
		meta: tool.meta,
		run: async (caller, input) => {
			if (write && input.confirmed !== true)
				throw new McpAgentApiError(
					400,
					"CONFIRMATION_REQUIRED",
					"Ask the user to approve this exact change, then call again with confirmed set to true",
				);
			return (await tool.run(caller, input)) as Json;
		},
	};
};

const requirePermission = (caller: McpAgentCaller, scope: McpScope) => {
	if (caller.scopes.includes(scope)) return;
	const label =
		MCP_PERMISSIONS.find((permission) => permission.scopes.includes(scope))
			?.label ?? scope;
	throw new McpAgentApiError(
		403,
		"MISSING_PERMISSION",
		`This needs the "${label}" permission. Reconnect Cap and allow it.`,
	);
};

const id = { type: "string", minLength: 5, maxLength: 128 };
const text = (maxLength: number) => ({ type: "string", maxLength });
const bool = { type: "boolean" };
const nullableBool = { type: ["boolean", "null"] };
const role = { type: "string", enum: ["admin", "member"] };

const segment = (value: unknown) => encodeURIComponent(String(value));
const query = (values: Record<string, unknown>) => {
	const params = new URLSearchParams();
	for (const [key, value] of Object.entries(values))
		if (typeof value === "string" && value.length > 0) params.set(key, value);
		else if (typeof value === "number" || typeof value === "boolean")
			params.set(key, String(value));
	const result = params.toString();
	return result ? `?${result}` : "";
};
const pick = (input: Json, keys: string[]) =>
	Object.fromEntries(
		keys
			.filter((key) => input[key] !== undefined)
			.map((key) => [key, input[key]]),
	);

const get = <T = Json>(
	caller: McpAgentCaller,
	scopes: readonly Agent.AgentScope[],
	path: string,
) => callAgentApi<T>(caller, scopes, "GET", path);

const write = <T = Json>(
	caller: McpAgentCaller,
	scopes: readonly Agent.AgentScope[],
	method: Exclude<AgentMethod, "GET">,
	path: string,
	body?: Json,
	idempotencyKey?: unknown,
) =>
	callAgentApi<T>(caller, scopes, method, path, {
		body,
		confirmed: true,
		idempotencyKey,
	});

const strip = (value: unknown): unknown => {
	if (Array.isArray(value)) return value.map(strip);
	if (!value || typeof value !== "object") return value;
	return Object.fromEntries(
		Object.entries(value)
			.filter(
				([key]) =>
					key !== "capabilities" && key !== "requestId" && key !== "billing",
			)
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
};

type Context = {
	cap: Cap;
	summary: { value: string | null; status: string };
	chapters: {
		value: { title: string; startMs: number }[] | null;
	};
	transcript: { status: string; text: string | null };
};

type CapComments = {
	id: string;
	status: string;
	comments:
		| {
				id: string;
				type: "text" | "audio" | "video";
				content: string;
				timestampMs: number | null;
				durationMs: number | null;
				parentCommentId: string | null;
				url: string;
				createdAt: string;
				author: { name: string | null };
		  }[]
		| null;
};

type Cue = { startMs: number; endMs: number; text: string };

export const maxFetchText = 200_000;
const maxWaitSeconds = 25;

const timestamp = (ms: number) => {
	const seconds = Math.floor(ms / 1_000);
	return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
};

const waitSeconds = {
	type: "integer",
	minimum: 0,
	maximum: maxWaitSeconds,
	description: "Wait up to this many seconds for it to finish",
};

const pollUntil = async <T>(
	read: () => Promise<T>,
	done: (value: T) => boolean,
	seconds: unknown,
) => {
	const deadline =
		Date.now() +
		Math.min(Math.max(Number(seconds) || 0, 0), maxWaitSeconds) * 1_000;
	let value = await read();
	while (!done(value) && Date.now() + 2_000 < deadline) {
		await new Promise((resolve) => setTimeout(resolve, 2_000));
		value = await read();
	}
	return value;
};

const pending = new Set(["queued", "running", "processing", "pending"]);
const isSettled = (value: unknown) =>
	!/"(status|state|phase)":"(queued|running|processing|pending|uploading)"/.test(
		JSON.stringify(value),
	);

const openAiFile = {
	type: "object",
	properties: {
		download_url: { type: "string" },
		file_id: { type: "string" },
		mime_type: { type: "string" },
		file_name: { type: "string" },
	},
	required: ["download_url", "file_id"],
	additionalProperties: true,
};

const viewerSettings = {
	disableComments: nullableBool,
	disableReactions: nullableBool,
	disableTranscript: nullableBool,
	disableCaptions: nullableBool,
	disableSummary: nullableBool,
	disableChapters: nullableBool,
	defaultPlaybackSpeed: { type: ["number", "null"], minimum: 0.25, maximum: 4 },
};

const read = ["caps:read"] as const;

export const mcpTools: McpToolDefinition[] = [
	define({
		name: "search",
		scope: "caps:read",
		title: "Search Cap recordings",
		description:
			"Search recordings you own or that are shared with you, by title. Returns ids for fetch.",
		kind: "read",
		properties: { query: text(200) },
		required: ["query"],
		run: async (caller, input) => {
			const result = await get<{ caps: Cap[] }>(
				caller,
				read,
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
	}),
	define({
		name: "fetch",
		scope: "caps:read",
		title: "Fetch a Cap recording",
		description:
			"Get up to 200,000 characters of one recording: title, summary, chapters and transcript.",
		kind: "read",
		properties: { id },
		required: ["id"],
		run: async (caller, input) => {
			const context = await get<Context>(
				caller,
				read,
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
			const full = parts.join("\n\n");
			const notice = `\n\n[Truncated. The full recording is at ${context.cap.shareUrl}]`;
			const truncated = full.length > maxFetchText;
			return {
				id: context.cap.id,
				title: context.cap.title,
				text: truncated
					? `${full.slice(0, maxFetchText - notice.length)}${notice}`
					: full,
				url: context.cap.shareUrl,
				metadata: {
					createdAt: context.cap.createdAt,
					durationMs: context.cap.durationMs,
					owner: context.cap.owner.name,
					transcript: context.transcript.status,
					truncated,
				},
			};
		},
	}),
	define({
		name: "caps_transcript",
		scope: "caps:read",
		title: "Read a Cap transcript",
		description:
			"Read timestamped transcript cues and the revision needed to edit them, 500 cues at a time.",
		kind: "read",
		properties: { id, offset: { type: "integer", minimum: 0 } },
		required: ["id"],
		run: async (caller, input) => {
			const transcript = await get<{ revision: string; cues: Cue[] }>(
				caller,
				read,
				`/caps/${segment(input.id)}/transcript?format=json`,
			);
			const offset = Number(input.offset ?? 0);
			const end = offset + 500;
			return {
				id: input.id,
				revision: transcript.revision,
				total: transcript.cues.length,
				offset,
				cues: transcript.cues
					.slice(offset, end)
					.map((cue, index) => ({ index: offset + index, ...cue })),
				nextOffset: end < transcript.cues.length ? end : null,
			};
		},
	}),
	define({
		name: "caps_comments",
		scope: "caps:read",
		title: "Read Cap comments",
		description:
			"Read the comments and replies on a recording you can see, oldest first, 200 at a time.",
		kind: "read",
		properties: { id, offset: { type: "integer", minimum: 0 } },
		required: ["id"],
		run: async (caller, input) => {
			const result = await get<CapComments>(
				caller,
				read,
				`/caps/${segment(input.id)}/comments`,
			);
			const comments = result.comments ?? [];
			const offset = Number(input.offset ?? 0);
			const end = offset + 200;
			return {
				id: result.id,
				status: result.status,
				total: comments.length,
				comments: comments.slice(offset, end).map((comment) => ({
					id: comment.id,
					type: comment.type,
					content: comment.content,
					timestampMs: comment.timestampMs,
					durationMs: comment.durationMs,
					parentCommentId: comment.parentCommentId,
					author: comment.author.name,
					createdAt: comment.createdAt,
					url: comment.url,
				})),
				nextOffset: end < comments.length ? end : null,
			};
		},
	}),
	define({
		name: "caps_status",
		scope: "caps:read",
		title: "Get Cap processing status",
		description:
			"Get upload, transcript and AI status for a recording. waitSeconds waits for running work.",
		kind: "read",
		properties: { id, waitSeconds },
		required: ["id"],
		run: (caller, input) =>
			pollUntil(
				() => get(caller, read, `/caps/${segment(input.id)}/status`),
				isSettled,
				input.waitSeconds,
			),
	}),
	define({
		name: "caps_settings_get",
		scope: "caps:read",
		title: "Get Cap viewer settings",
		description:
			"Get a recording's viewer settings, what it inherits, and the effective values.",
		kind: "read",
		properties: { id },
		required: ["id"],
		run: (caller, input) =>
			get(caller, read, `/caps/${segment(input.id)}/settings`),
	}),
	define({
		name: "caps_shares_get",
		scope: "caps:read",
		title: "Get Cap sharing",
		description:
			"List the organizations and spaces a recording you own is shared with.",
		kind: "read",
		properties: { id },
		required: ["id"],
		run: (caller, input) =>
			get(caller, read, `/caps/${segment(input.id)}/shares`),
	}),
	define({
		name: "operations_get",
		scope: "caps:read",
		title: "Get a Cap operation",
		description:
			"Get the state of a queued operation such as a duplicate, delete or import. waitSeconds waits for it.",
		kind: "read",
		properties: { operationId: id, waitSeconds },
		required: ["operationId"],
		run: (caller, input) =>
			pollUntil(
				() =>
					get<{ state: string }>(
						caller,
						read,
						`/operations/${segment(input.operationId)}`,
					),
				(operation) => !pending.has(operation.state),
				input.waitSeconds,
			),
	}),
	define({
		name: "account_get",
		scope: "profile:read",
		title: "Get your Cap account",
		description: "Get your name, email and default organization.",
		kind: "read",
		run: async (caller) => {
			const me = await get<Json>(
				caller,
				["profile:read", "organizations:read"],
				"/me",
			);
			return pick(me, [
				"id",
				"email",
				"name",
				"lastName",
				"activeOrganizationId",
				"defaultOrganizationId",
			]);
		},
	}),
	define({
		name: "organizations_list",
		scope: "organizations:read",
		title: "List Cap organizations",
		description: "List the organizations you belong to, with your role.",
		kind: "read",
		run: async (caller) => {
			const result = await get<{
				organizations: { id: string; name: string; role: string }[];
			}>(caller, ["organizations:read"], "/organizations");
			return {
				organizations: result.organizations.map((organization) => ({
					id: organization.id,
					name: organization.name,
					role: organization.role,
				})),
			};
		},
	}),
	define({
		name: "organization_get",
		scope: "organizations:read",
		title: "Get a Cap organization",
		description:
			"Get an organization's name, your role and its viewer settings.",
		kind: "read",
		properties: { organizationId: id },
		required: ["organizationId"],
		run: async (caller, input) => {
			const result = await get<{ organization: Json }>(
				caller,
				["organizations:read"],
				`/organizations/${segment(input.organizationId)}`,
			);
			return result.organization;
		},
	}),
	define({
		name: "organization_members",
		scope: "organizations:read",
		title: "List organization members",
		description: "List an organization's members with their roles.",
		kind: "read",
		properties: { organizationId: id },
		required: ["organizationId"],
		run: (caller, input) =>
			get(
				caller,
				["organizations:read"],
				`/organizations/${segment(input.organizationId)}/members`,
			),
	}),
	define({
		name: "spaces_list",
		scope: "library:read",
		title: "List Cap spaces",
		description: "List the spaces you can see in an organization.",
		kind: "read",
		properties: { organizationId: id },
		required: ["organizationId"],
		run: async (caller, input) => {
			const result = await get<{
				spaces: {
					id: string;
					name: string;
					description: string | null;
					privacy: string;
					public: boolean;
					role: string | null;
					counts: { caps: number; members: number };
				}[];
			}>(
				caller,
				["library:read"],
				`/organizations/${segment(input.organizationId)}/spaces`,
			);
			return {
				spaces: result.spaces.map((space) => ({
					id: space.id,
					name: space.name,
					description: space.description,
					privacy: space.privacy,
					public: space.public,
					role: space.role,
					caps: space.counts.caps,
					members: space.counts.members,
				})),
			};
		},
	}),
	define({
		name: "space_members",
		scope: "library:read",
		title: "List space members",
		description: "List the members of a space.",
		kind: "read",
		properties: { spaceId: id },
		required: ["spaceId"],
		run: (caller, input) =>
			get(
				caller,
				["library:read"],
				`/spaces/${segment(input.spaceId)}/members`,
			),
	}),
	define({
		name: "folders_list",
		scope: "library:read",
		title: "List Cap folders",
		description:
			"List folders. No spaceId lists your personal folders, spaceId set to the organization id lists organization folders, and a space id lists that space's folders.",
		kind: "read",
		properties: {
			organizationId: id,
			spaceId: text(128),
			parentId: text(128),
		},
		required: ["organizationId"],
		run: async (caller, input) => {
			const result = await get<{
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
	}),
	define({
		name: "caps_comment",
		scope: "caps:comment",
		title: "Comment on a Cap",
		description:
			"Post a comment on a recording as you. Optional timestampMs pins it to a moment.",
		kind: "add",
		properties: {
			id,
			content: { type: "string", minLength: 1, maxLength: 5_000 },
			timestampMs: { type: "integer", minimum: 0 },
		},
		required: ["id", "content"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:comment"],
				"POST",
				`/caps/${segment(input.id)}/comments`,
				{ content: input.content, timestampMs: input.timestampMs ?? null },
				input.idempotencyKey,
			),
	}),
	define({
		name: "caps_reply",
		scope: "caps:comment",
		title: "Reply to a Cap comment",
		description: "Reply to a comment on a recording as you.",
		kind: "add",
		properties: {
			id,
			commentId: { type: "string", minLength: 1, maxLength: 128 },
			content: { type: "string", minLength: 1, maxLength: 5_000 },
		},
		required: ["id", "commentId", "content"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:comment"],
				"POST",
				`/caps/${segment(input.id)}/comments/${segment(input.commentId)}/replies`,
				{ content: input.content, timestampMs: null },
				input.idempotencyKey,
			),
	}),
	define({
		name: "caps_react",
		scope: "caps:comment",
		title: "React to a Cap",
		description: "Add an emoji reaction to a recording as you.",
		kind: "add",
		properties: {
			id,
			emoji: { type: "string", minLength: 1, maxLength: 16 },
			timestampMs: { type: "integer", minimum: 0 },
		},
		required: ["id", "emoji"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:comment"],
				"POST",
				`/caps/${segment(input.id)}/reactions`,
				{ content: input.emoji, timestampMs: input.timestampMs ?? null },
				input.idempotencyKey,
			),
	}),
	define({
		name: "caps_comment_delete",
		scope: "caps:comment",
		title: "Delete a Cap comment",
		description: "Delete a comment or reaction you wrote.",
		kind: "remove",
		properties: {
			id,
			commentId: { type: "string", minLength: 1, maxLength: 128 },
		},
		required: ["id", "commentId"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:comment"],
				"DELETE",
				`/caps/${segment(input.id)}/comments/${segment(input.commentId)}`,
			),
	}),
	define({
		name: "caps_update_title",
		scope: "caps:write",
		title: "Rename a Cap",
		description: "Change the title of a recording you can edit.",
		kind: "edit",
		properties: { id, title: { type: "string", minLength: 1, maxLength: 200 } },
		required: ["id", "title"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:write"],
				"PATCH",
				`/caps/${segment(input.id)}`,
				{
					title: input.title,
				},
			),
	}),
	define({
		name: "caps_set_visibility",
		scope: "caps:write",
		title: "Set Cap visibility",
		description:
			"Make a recording's share link public (anyone with the link) or private.",
		kind: "edit",
		properties: { id, public: bool },
		required: ["id", "public"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:write"],
				"PATCH",
				`/caps/${segment(input.id)}`,
				{
					public: input.public,
				},
			),
	}),
	define({
		name: "caps_settings_update",
		scope: "caps:write",
		title: "Update Cap viewer settings",
		description:
			"Turn viewer features on or off for one recording. true hides the feature, null inherits.",
		kind: "edit",
		properties: { id, ...viewerSettings },
		required: ["id"],
		run: async (caller, input) => {
			const settings = pick(input, Object.keys(viewerSettings));
			if (Object.keys(settings).length === 0)
				throw new McpAgentApiError(
					400,
					"INVALID_REQUEST",
					"Provide at least one setting",
				);
			return write(
				caller,
				["caps:read", "caps:write"],
				"PATCH",
				`/caps/${segment(input.id)}/settings`,
				settings,
			);
		},
	}),
	define({
		name: "caps_transcript_update",
		scope: "caps:write",
		title: "Edit a Cap transcript",
		description:
			"Change transcript cues. Pass the revision from caps_transcript, then edits (index and new text) or every cue.",
		kind: "edit",
		properties: {
			id,
			expectedRevision: { type: "string", minLength: 1, maxLength: 128 },
			edits: {
				type: "array",
				maxItems: 500,
				items: {
					type: "object",
					properties: {
						index: { type: "integer", minimum: 0 },
						text: { type: "string", maxLength: 2_000 },
					},
					required: ["index", "text"],
					additionalProperties: false,
				},
			},
			cues: {
				type: "array",
				maxItems: 20_000,
				items: {
					type: "object",
					properties: {
						startMs: { type: "integer", minimum: 0 },
						endMs: { type: "integer", minimum: 0 },
						text: { type: "string", maxLength: 2_000 },
					},
					required: ["startMs", "endMs", "text"],
					additionalProperties: false,
				},
			},
		},
		required: ["id", "expectedRevision"],
		run: async (caller, input) => {
			const edits = input.edits as
				| { index: number; text: string }[]
				| undefined;
			let cues = input.cues as Cue[] | undefined;
			if (!cues === !edits)
				throw new McpAgentApiError(
					400,
					"INVALID_REQUEST",
					"Pass either edits or cues",
				);
			if (edits) {
				const current = await get<{ revision: string; cues: Cue[] }>(
					caller,
					read,
					`/caps/${segment(input.id)}/transcript?format=json`,
				);
				if (current.revision !== input.expectedRevision)
					throw new McpAgentApiError(
						409,
						"CONFLICT",
						"The transcript changed. Read it again with caps_transcript.",
					);
				cues = current.cues.map((cue) => ({ ...cue }));
				for (const edit of edits) {
					const cue = cues[edit.index];
					if (!cue)
						throw new McpAgentApiError(
							400,
							"INVALID_REQUEST",
							`There is no cue ${edit.index}`,
						);
					cue.text = edit.text;
				}
			}
			return write(
				caller,
				["caps:read", "caps:write"],
				"PUT",
				`/caps/${segment(input.id)}/transcript`,
				{ expectedRevision: input.expectedRevision, cues },
			);
		},
	}),
	define({
		name: "caps_duplicate",
		scope: "caps:write",
		title: "Duplicate a Cap",
		description:
			"Copy a recording you own. Returns an operation; use operations_get to get the new id.",
		kind: "add",
		properties: { id },
		required: ["id"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:write"],
				"POST",
				`/caps/${segment(input.id)}/duplicate`,
				{},
				input.idempotencyKey,
			),
	}),
	define({
		name: "caps_upload_start",
		scope: "caps:upload",
		title: "Start a Cap upload",
		description:
			"Create a recording and get a short-lived link to PUT one MP4 file to, with its headers. Then call caps_upload_finish.",
		kind: "add",
		properties: {
			fileName: { type: "string", minLength: 1, maxLength: 200 },
			contentLength: { type: "integer", minimum: 1 },
			title: text(200),
			organizationId: text(128),
			folderId: text(128),
			durationSeconds: { type: "number", minimum: 0 },
		},
		required: ["fileName"],
		run: async (caller, input) => {
			await limitVideoUploads(caller);
			const created = await write<{
				id: string;
				shareUrl: string;
				rawFileKey: string;
				upload: Json;
			}>(
				caller,
				["caps:read", "caps:upload"],
				"POST",
				"/uploads",
				{
					...pick(input, [
						"fileName",
						"contentLength",
						"title",
						"organizationId",
						"folderId",
						"durationSeconds",
					]),
					contentType: "video/mp4",
				},
				input.idempotencyKey,
			);
			return {
				id: created.id,
				shareUrl: created.shareUrl,
				rawFileKey: created.rawFileKey,
				upload: created.upload,
				next: "PUT the file to upload.url with upload.headers, then call caps_upload_finish with id and rawFileKey.",
			};
		},
	}),
	define({
		name: "caps_upload_finish",
		scope: "caps:upload",
		title: "Finish a Cap upload",
		description:
			"Finish an upload after the file was sent, and start processing it like a desktop upload.",
		kind: "add",
		properties: {
			id,
			rawFileKey: { type: "string", minLength: 1, maxLength: 512 },
			contentLength: { type: "integer", minimum: 1 },
		},
		required: ["id", "rawFileKey"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:upload"],
				"POST",
				`/uploads/${segment(input.id)}/complete`,
				pick(input, ["rawFileKey", "contentLength"]),
				input.idempotencyKey,
			),
	}),
	define({
		name: "caps_import_url",
		scope: "caps:upload",
		title: "Import a video into Cap",
		description:
			"Create a recording from a public HTTPS link to an MP4 file, up to 500 MB. In ChatGPT, pass an attached video as file.",
		kind: "add",
		properties: {
			url: text(2_048),
			file: openAiFile,
			title: text(200),
			organizationId: text(128),
			folderId: text(128),
		},
		meta: { "openai/fileParams": ["file"] },
		run: (caller, input) => {
			const file = input.file as
				| { download_url?: unknown; file_name?: unknown }
				| undefined;
			const url =
				typeof file?.download_url === "string"
					? file.download_url
					: typeof input.url === "string"
						? input.url
						: null;
			if (!url)
				throw new McpAgentApiError(400, "INVALID_REQUEST", "Pass url or file");
			return importVideoFromUrl(caller, {
				url,
				fileName:
					typeof file?.file_name === "string" ? file.file_name : undefined,
				title: typeof input.title === "string" ? input.title : undefined,
				organizationId:
					typeof input.organizationId === "string"
						? input.organizationId
						: undefined,
				folderId:
					typeof input.folderId === "string" ? input.folderId : undefined,
				idempotencyKey: input.idempotencyKey,
			});
		},
	}),
	define({
		name: "caps_import_loom",
		scope: "caps:upload",
		title: "Import a Loom video",
		description:
			"Copy a Loom video into an organization. Also needs the edit permission, and spaceName needs the organize permission. Returns an operation to follow with operations_get.",
		kind: "add",
		properties: {
			organizationId: id,
			loomUrl: { type: "string", minLength: 1, maxLength: 2_048 },
			spaceName: text(255),
		},
		required: ["organizationId", "loomUrl"],
		run: (caller, input) => {
			requirePermission(caller, "caps:write");
			if (input.spaceName !== undefined)
				requirePermission(caller, "library:write");
			return write(
				caller,
				["caps:read", "caps:upload", "caps:write", "library:write"],
				"POST",
				`/organizations/${segment(input.organizationId)}/imports/loom`,
				pick(input, ["loomUrl", "spaceName"]),
				input.idempotencyKey,
			);
		},
	}),
	define({
		name: "caps_move",
		scope: "library:write",
		title: "Move a Cap",
		description:
			"Move a recording you own. Use container personal, organization or space to match where folders_list found the folder. folderId null moves it to the top level.",
		kind: "edit",
		properties: {
			id,
			container: {
				type: "string",
				enum: ["personal", "organization", "space"],
			},
			organizationId: id,
			spaceId: text(128),
			folderId: { type: ["string", "null"], maxLength: 128 },
		},
		required: ["id", "container", "organizationId"],
		run: (caller, input) =>
			write(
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
			),
	}),
	define({
		name: "caps_share_set",
		scope: "library:write",
		title: "Share a Cap",
		description:
			"Share a recording you own with an organization or space, or stop sharing it with remove true.",
		kind: "edit",
		properties: {
			id,
			targetType: { type: "string", enum: ["organization", "space"] },
			targetId: id,
			folderId: { type: ["string", "null"], maxLength: 128 },
			remove: bool,
		},
		required: ["id", "targetType", "targetId"],
		run: (caller, input) => {
			const path = `/caps/${segment(input.id)}/shares/${input.targetType === "space" ? "spaces" : "organizations"}/${segment(input.targetId)}`;
			return input.remove === true
				? write(caller, ["caps:read", "library:write"], "DELETE", path)
				: write(caller, ["caps:read", "library:write"], "PUT", path, {
						folderId: input.folderId ?? null,
					});
		},
	}),
	define({
		name: "folder_create",
		scope: "library:write",
		title: "Create a Cap folder",
		description:
			"Create a folder. Leave spaceId empty for a personal folder, or set it to the organization id or a space id.",
		kind: "add",
		properties: {
			organizationId: id,
			name: { type: "string", minLength: 1, maxLength: 255 },
			spaceId: text(128),
			parentId: text(128),
			color: { type: "string", enum: ["normal", "blue", "red", "yellow"] },
		},
		required: ["organizationId", "name"],
		run: (caller, input) =>
			write(
				caller,
				["library:read", "library:write"],
				"POST",
				`/organizations/${segment(input.organizationId)}/folders`,
				pick(input, ["name", "spaceId", "parentId", "color"]),
				input.idempotencyKey,
			),
	}),
	define({
		name: "folder_update",
		scope: "library:write",
		title: "Update a Cap folder",
		description: "Rename, recolor, or move a folder.",
		kind: "edit",
		properties: {
			folderId: id,
			name: { type: "string", minLength: 1, maxLength: 255 },
			color: { type: "string", enum: ["normal", "blue", "red", "yellow"] },
			parentId: { type: ["string", "null"], maxLength: 128 },
		},
		required: ["folderId"],
		run: (caller, input) =>
			write(
				caller,
				["library:read", "library:write"],
				"PATCH",
				`/folders/${segment(input.folderId)}`,
				pick(input, ["name", "color", "parentId"]),
			),
	}),
	define({
		name: "folder_delete",
		scope: "library:write",
		title: "Delete a Cap folder",
		description:
			"Delete a folder. Recordings inside it move up a level and are not deleted.",
		kind: "remove",
		properties: { folderId: id },
		required: ["folderId"],
		run: (caller, input) =>
			write(
				caller,
				["library:read", "library:write"],
				"DELETE",
				`/folders/${segment(input.folderId)}`,
			),
	}),
	define({
		name: "space_create",
		scope: "library:write",
		title: "Create a Cap space",
		description: "Create a space in an organization.",
		kind: "add",
		properties: {
			organizationId: id,
			name: { type: "string", minLength: 1, maxLength: 255 },
			description: text(1_000),
			privacy: { type: "string", enum: ["Public", "Private"] },
		},
		required: ["organizationId", "name"],
		run: (caller, input) =>
			write(
				caller,
				["library:read", "library:write"],
				"POST",
				`/organizations/${segment(input.organizationId)}/spaces`,
				pick(input, ["name", "description", "privacy"]),
				input.idempotencyKey,
			),
	}),
	define({
		name: "space_update",
		scope: "library:write",
		title: "Update a Cap space",
		description:
			"Change a space's name, description, privacy or viewer settings.",
		kind: "edit",
		properties: {
			spaceId: id,
			name: { type: "string", minLength: 1, maxLength: 255 },
			description: { type: ["string", "null"], maxLength: 1_000 },
			privacy: { type: "string", enum: ["Public", "Private"] },
			settings: {
				type: "object",
				properties: viewerSettings,
				additionalProperties: false,
			},
		},
		required: ["spaceId"],
		run: (caller, input) =>
			write(
				caller,
				["library:read", "library:write"],
				"PATCH",
				`/spaces/${segment(input.spaceId)}`,
				pick(input, ["name", "description", "privacy", "settings"]),
			),
	}),
	define({
		name: "space_delete",
		scope: "library:write",
		title: "Delete a Cap space",
		description:
			"Delete a space. Recordings shared to it stay in their owners' libraries.",
		kind: "remove",
		properties: { spaceId: id },
		required: ["spaceId"],
		run: (caller, input) =>
			write(
				caller,
				["library:read", "library:write"],
				"DELETE",
				`/spaces/${segment(input.spaceId)}`,
			),
	}),
	define({
		name: "space_member_set",
		scope: "library:write",
		title: "Set a space member",
		description:
			"Add an organization member to a space, change their role, or remove them with remove true.",
		kind: "edit",
		properties: { spaceId: id, userId: id, role, remove: bool },
		required: ["spaceId", "userId"],
		run: async (caller, input) => {
			const base = `/spaces/${segment(input.spaceId)}/members`;
			if (input.remove === true)
				return write(
					caller,
					["library:read", "library:write"],
					"DELETE",
					`${base}/${segment(input.userId)}`,
				);
			const members = await get<{ members: { userId: string }[] }>(
				caller,
				["library:read"],
				base,
			);
			return members.members.some((member) => member.userId === input.userId)
				? write(
						caller,
						["library:read", "library:write"],
						"PATCH",
						`${base}/${segment(input.userId)}`,
						{ role: input.role ?? "member" },
					)
				: write(caller, ["library:read", "library:write"], "POST", base, {
						userId: input.userId,
						role: input.role ?? "member",
					});
		},
	}),
	define({
		name: "public_page_update",
		scope: "library:write",
		title: "Update a public page",
		description:
			"Publish or hide a folder's or space's public page and change its title, text and layout.",
		kind: "edit",
		properties: {
			kind: { type: "string", enum: ["folder", "space"] },
			id,
			public: bool,
			title: text(PublicCollection.PUBLIC_PAGE_TITLE_MAX_LENGTH),
			subtitle: text(PublicCollection.PUBLIC_PAGE_SUBTITLE_MAX_LENGTH),
			hideTitle: bool,
			hideCopyLink: bool,
			ctaLabel: text(PublicCollection.PUBLIC_PAGE_CTA_LABEL_MAX_LENGTH),
			ctaUrl: text(PublicCollection.PUBLIC_PAGE_CTA_URL_MAX_LENGTH),
			layout: {
				type: "string",
				enum: [...PublicCollection.PublicCollectionLayout.literals],
			},
			gridColumns: {
				type: "integer",
				enum: [...PublicCollection.PublicCollectionGridColumns.literals],
			},
		},
		required: ["kind", "id"],
		run: (caller, input) =>
			write(
				caller,
				["library:read", "library:write"],
				"PATCH",
				`/${input.kind === "space" ? "spaces" : "folders"}/${segment(input.id)}/public-page`,
				pick(input, [
					"public",
					"title",
					"subtitle",
					"hideTitle",
					"hideCopyLink",
					"ctaLabel",
					"ctaUrl",
					"layout",
					"gridColumns",
				]),
			),
	}),
	define({
		name: "caps_process",
		scope: "caps:process",
		title: "Process a Cap",
		description:
			"Start transcript or AI processing (summary, chapters, title) for a recording. retry redoes finished work.",
		kind: "edit",
		idempotent: false,
		properties: {
			id,
			target: { type: "string", enum: ["transcript", "ai", "all"] },
			retry: bool,
		},
		required: ["id", "target"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:process"],
				"POST",
				`/caps/${segment(input.id)}/process`,
				{ target: input.target, retry: input.retry === true },
			),
	}),
	define({
		name: "analytics_get",
		scope: "analytics:read",
		title: "Get Cap analytics",
		description:
			"Get view analytics for an organization, one of its spaces, or one recording over a day, week, month or year.",
		kind: "read",
		properties: {
			organizationId: id,
			spaceId: text(128),
			capId: text(128),
			range: { type: "string", enum: ["day", "week", "month", "year"] },
		},
		required: ["organizationId"],
		run: (caller, input) =>
			get(
				caller,
				["analytics:read"],
				`/analytics${query({
					organizationId: input.organizationId,
					spaceId: input.spaceId,
					capId: input.capId,
					range: input.range ?? "month",
				})}`,
			),
	}),
	define({
		name: "notifications_list",
		scope: "notifications:read",
		title: "List Cap notifications",
		description:
			"List your notifications, newest first. unread true shows only unread.",
		kind: "read",
		properties: { unread: bool, cursor: text(1_024) },
		run: (caller, input) =>
			get(
				caller,
				["notifications:read"],
				`/me/notifications${query({
					limit: "25",
					cursor: input.cursor,
					unread: input.unread === true ? "true" : undefined,
				})}`,
			),
	}),
	define({
		name: "notifications_mark_read",
		scope: "notifications:write",
		title: "Mark notifications read",
		description: "Mark some notifications, or all with all true, as read.",
		kind: "edit",
		properties: {
			ids: { type: "array", maxItems: 100, items: text(128) },
			all: bool,
		},
		run: (caller, input) =>
			write(
				caller,
				["notifications:read", "notifications:write"],
				"POST",
				"/me/notifications/read",
				pick(input, ["ids", "all"]),
			),
	}),
	define({
		name: "notification_preferences_get",
		scope: "notifications:read",
		title: "Get notification settings",
		description: "Get which Cap notifications you have paused.",
		kind: "read",
		run: (caller) =>
			get(caller, ["notifications:read"], "/me/notification-preferences"),
	}),
	define({
		name: "notification_preferences_update",
		scope: "notifications:write",
		title: "Update notification settings",
		description:
			"Pause or resume comment, reply, view and reaction notifications.",
		kind: "edit",
		properties: {
			pauseComments: bool,
			pauseReplies: bool,
			pauseViews: bool,
			pauseReactions: bool,
			pauseAnonymousViews: bool,
		},
		run: (caller, input) =>
			write(
				caller,
				["notifications:read", "notifications:write"],
				"PATCH",
				"/me/notification-preferences",
				pick(input, [
					"pauseComments",
					"pauseReplies",
					"pauseViews",
					"pauseReactions",
					"pauseAnonymousViews",
				]),
			),
	}),
	define({
		name: "caps_delete",
		scope: "caps:delete",
		title: "Delete a Cap",
		description:
			"Delete a recording you own, with its video, transcript and comments. This cannot be undone.",
		kind: "remove",
		properties: { id },
		required: ["id"],
		run: (caller, input) =>
			write(
				caller,
				["caps:read", "caps:delete"],
				"DELETE",
				`/caps/${segment(input.id)}`,
			),
	}),
	define({
		name: "organization_update",
		scope: "organizations:manage",
		title: "Update a Cap organization",
		description:
			"Rename an organization or set the email domain that can join it.",
		kind: "edit",
		properties: {
			organizationId: id,
			name: { type: "string", minLength: 1, maxLength: 255 },
			allowedEmailDomain: { type: ["string", "null"], maxLength: 255 },
		},
		required: ["organizationId"],
		run: (caller, input) =>
			write(
				caller,
				["organizations:read", "organizations:manage"],
				"PATCH",
				`/organizations/${segment(input.organizationId)}`,
				pick(input, ["name", "allowedEmailDomain"]),
			),
	}),
	define({
		name: "organization_settings_update",
		scope: "organizations:manage",
		title: "Update organization settings",
		description:
			"Change an organization's default viewer settings and AI language.",
		kind: "edit",
		properties: {
			organizationId: id,
			disableComments: bool,
			disableReactions: bool,
			disableTranscript: bool,
			disableCaptions: bool,
			disableSummary: bool,
			disableChapters: bool,
			hideShareableLinkCapLogo: bool,
			defaultPlaybackSpeed: { type: "number", minimum: 0.25, maximum: 4 },
			aiGenerationLanguage: text(16),
		},
		required: ["organizationId"],
		run: (caller, input) =>
			write(
				caller,
				["organizations:read", "organizations:manage"],
				"PATCH",
				`/organizations/${segment(input.organizationId)}/settings`,
				pick(input, [
					"disableComments",
					"disableReactions",
					"disableTranscript",
					"disableCaptions",
					"disableSummary",
					"disableChapters",
					"hideShareableLinkCapLogo",
					"defaultPlaybackSpeed",
					"aiGenerationLanguage",
				]),
			),
	}),
	define({
		name: "organization_invites",
		scope: "organizations:members",
		title: "List organization invites",
		description: "List an organization's pending invites.",
		kind: "read",
		properties: { organizationId: id },
		required: ["organizationId"],
		run: (caller, input) =>
			get(
				caller,
				["organizations:read", "organizations:members"],
				`/organizations/${segment(input.organizationId)}/invites`,
			),
	}),
	define({
		name: "organization_invite_add",
		scope: "organizations:members",
		title: "Invite to a Cap organization",
		description:
			"Invite someone to an organization by email. sendEmail false creates the invite without emailing.",
		kind: "add",
		properties: {
			organizationId: id,
			email: { type: "string", minLength: 3, maxLength: 255 },
			role,
			sendEmail: bool,
		},
		required: ["organizationId", "email"],
		run: (caller, input) =>
			write(
				caller,
				["organizations:read", "organizations:members"],
				"POST",
				`/organizations/${segment(input.organizationId)}/invites`,
				pick(input, ["email", "role", "sendEmail"]),
				input.idempotencyKey,
			),
	}),
	define({
		name: "organization_invite_remove",
		scope: "organizations:members",
		title: "Cancel an organization invite",
		description: "Cancel a pending invite.",
		kind: "remove",
		properties: { organizationId: id, inviteId: id },
		required: ["organizationId", "inviteId"],
		run: (caller, input) =>
			write(
				caller,
				["organizations:read", "organizations:members"],
				"DELETE",
				`/organizations/${segment(input.organizationId)}/invites/${segment(input.inviteId)}`,
			),
	}),
	define({
		name: "organization_member_role",
		scope: "organizations:members",
		title: "Change a member's role",
		description: "Make an organization member an admin or a member.",
		kind: "edit",
		properties: { organizationId: id, memberId: id, role },
		required: ["organizationId", "memberId", "role"],
		run: (caller, input) =>
			write(
				caller,
				["organizations:read", "organizations:members"],
				"PATCH",
				`/organizations/${segment(input.organizationId)}/members/${segment(input.memberId)}`,
				{ role: input.role },
			),
	}),
	define({
		name: "organization_member_seat",
		scope: "organizations:members",
		title: "Set a member's Pro seat",
		description: "Give an organization member a Pro seat or take it away.",
		kind: "edit",
		properties: { organizationId: id, memberId: id, enabled: bool },
		required: ["organizationId", "memberId", "enabled"],
		run: (caller, input) =>
			write(
				caller,
				["organizations:read", "organizations:members"],
				"PATCH",
				`/organizations/${segment(input.organizationId)}/members/${segment(input.memberId)}/seat`,
				{ enabled: input.enabled },
			),
	}),
	define({
		name: "organization_member_remove",
		scope: "organizations:members",
		title: "Remove an organization member",
		description: "Remove someone from an organization.",
		kind: "remove",
		properties: { organizationId: id, memberId: id },
		required: ["organizationId", "memberId"],
		run: (caller, input) =>
			write(
				caller,
				["organizations:read", "organizations:members"],
				"DELETE",
				`/organizations/${segment(input.organizationId)}/members/${segment(input.memberId)}`,
			),
	}),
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

const planRequired =
	/\b(Cap Pro is required|requires Cap Pro|Upgrade to Cap Pro)\b/i;

const planMessage = () =>
	`This is not available on your current plan. See ${mcpIssuer()}/pricing`;

export const mcpToolFailure = (error: unknown) => {
	let message = "Cap could not complete this request";
	// REQUEST_FAILED is not one of Cap's agent errors, so its text is not for users.
	if (error instanceof McpAgentApiError && error.code !== "REQUEST_FAILED") {
		if (planRequired.test(error.message)) message = planMessage();
		else if (error.status < 500 || error.code === "TRY_AGAIN")
			message = error.message;
	}
	return {
		content: [{ type: "text" as const, text: message }],
		isError: true,
	};
};
