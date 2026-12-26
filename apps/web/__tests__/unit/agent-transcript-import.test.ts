import { agentApiIdempotency } from "@cap/database/schema";
import {
	Agent,
	DatabaseError,
	Organisation,
	User,
	Video,
} from "@cap/web-domain";
import { type HttpApi, HttpApiBuilder, HttpServer } from "@effect/platform";
import { getTableColumns } from "drizzle-orm";
import { drizzle } from "drizzle-orm/mysql-proxy";
import { Effect, Layer, Option } from "effect";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";
import { agentTranscriptRevision, renderAgentVtt } from "@/lib/agent-api";
import {
	Database,
	type DbClient,
} from "../../../../packages/web-backend/src/Database";

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ WEB_URL: "http://localhost" }),
}));
vi.mock("@cap/database/auth/auth-options", () => ({ authOptions: () => ({}) }));
vi.mock("@cap/database/emails/config", () => ({}));
vi.mock("@/actions/loom", () => ({}));
vi.mock("@/app/(org)/dashboard/analytics/data", () => ({}));
vi.mock("@/lib/developer-video-upload", () => ({}));
vi.mock("@/lib/generate-ai", () => ({}));
vi.mock("@/lib/loom-csv-import", () => ({}));
vi.mock("@/lib/Notification", () => ({}));
vi.mock("@/lib/organization-provisioning", () => ({}));
vi.mock("@/lib/sync-video-storage-names", () => ({}));
vi.mock("@/lib/transcribe", () => ({}));
vi.mock("@/lib/video-download-access", () => ({}));
vi.mock("@/lib/video-processing", () => ({}));
vi.mock("@/workflows/agent-cap-operation", () => ({}));
vi.mock("@/workflows/import-loom-video", () => ({}));
vi.mock("workflow/api", () => ({}));
vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	const { Database } = await import(
		"../../../../packages/web-backend/src/Database"
	);
	const { resolveEffectiveVideoRules } = await import(
		"../../../../packages/web-backend/src/Videos/EffectiveVideoRules"
	);
	return {
		Database,
		resolveEffectiveVideoRules,
		Storage: Context.GenericTag("agent-import-test/Storage"),
		Videos: Context.GenericTag("agent-import-test/Videos"),
	};
});

const transcriptKey = "owner/video/transcription.vtt";
const cues = [
	{ startMs: 0, endMs: 1_500, text: "Hello there" },
	{ startMs: 1_500, endMs: 4_000, text: "This is the plan" },
];
const vtt = renderAgentVtt(cues);

let principalId = "owner";
let scopes: Agent.AgentScope[] = ["caps:read", "caps:write"];
let status: string | null = null;
let disabled = false;
let objects = new Map<string, string>();
let writes: { sql: string; params: unknown[] }[] = [];
let idempotencyId: unknown;
let dispose: () => Promise<void>;

const date = "2026-12-01 12:00:00";
const client = drizzle(async (sql, params) => {
	if (/^(insert|update|delete)/.test(sql)) {
		if (sql.startsWith("insert into `agent_api_idempotency`")) {
			idempotencyId = params[0];
		}
		writes.push({ sql, params });
		return { rows: [{ affectedRows: 1 }] as never };
	}
	if (sql.includes("from `agent_api_idempotency`")) {
		const record: Record<string, unknown> = {
			id: idempotencyId,
			requestHash: writes[0]?.params.find(
				(value, index) => index > 3 && /^[a-f0-9]{64}$/.test(String(value)),
			),
			state: "pending",
			expiresAt: "2099-01-01 00:00:00",
		};
		return {
			rows: [
				Object.values(getTableColumns(agentApiIdempotency)).map(
					(column) => record[column.name] ?? null,
				),
			],
		};
	}
	if (sql.includes("for update")) {
		return { rows: params.includes("owner") ? [["video", status]] : [] };
	}
	if (sql.includes("from `space_videos`")) return { rows: [] };
	if (sql.includes("from `videos`")) {
		return {
			rows: [
				[
					"video",
					"owner",
					"Owner",
					"org",
					"Demo",
					true,
					false,
					60,
					null,
					date,
					date,
					1920,
					1080,
					30,
					{ type: "webMP4" },
					{},
					status,
					{ disableTranscript: disabled },
					null,
					0,
					0,
					null,
					null,
				],
			],
		};
	}
	throw new Error(`Unexpected query: ${sql}`);
});
Object.assign(client, {
	transaction: (run: (tx: unknown) => unknown) => run(client),
});

vi.mock("@/lib/agent-server", async () => {
	const { Storage, Videos } = await import("@cap/web-backend");
	return {
		agentApiToHandler: (
			api: Layer.Layer<
				HttpApi.Api,
				never,
				Database | Agent.AgentHttpAuthMiddleware
			>,
		) => {
			const web = HttpApiBuilder.toWebHandler(
				api.pipe(
					Layer.provide(
						Layer.succeed(
							Database,
							Database.make({
								use: (callback) =>
									Effect.tryPromise({
										try: () => callback(client as unknown as DbClient),
										catch: (cause) => new DatabaseError({ cause }),
									}),
							}),
						),
					),
					Layer.provide(
						Layer.succeed(Storage, {
							getAccessForVideo: () =>
								Effect.succeed([
									{
										getObject: (key: string) =>
											Effect.sync(() => Option.fromNullable(objects.get(key))),
										putObject: (key: string, body: string) =>
											Effect.sync(() => void objects.set(key, body)),
									},
								]),
						} as never),
					),
					Layer.provide(
						Layer.mock(Videos, {
							_tag: "Videos",
							getByIdForViewing: () =>
								Effect.sync(() =>
									Option.some([
										new Video.Video({
											id: Video.VideoId.make("video"),
											ownerId: User.UserId.make("owner"),
											orgId: Organisation.OrganisationId.make("org"),
											name: "Demo",
											public: true,
											source: { type: "webMP4" },
											metadata: Option.none(),
											bucketId: Option.none(),
											storageIntegrationId: Option.none(),
											folderId: Option.none(),
											transcriptionStatus: Option.none(),
											width: Option.none(),
											height: Option.none(),
											duration: Option.some(60),
											createdAt: new Date(),
											updatedAt: new Date(),
										}),
										Option.none(),
									] as const),
								),
						}),
					),
					Layer.provide(
						Layer.succeed(
							Agent.AgentHttpAuthMiddleware,
							Effect.sync(() =>
								Agent.AgentPrincipal.of({
									id: User.UserId.make(principalId),
									email: "owner@example.com",
									activeOrganizationId: Organisation.OrganisationId.make("org"),
									scopes: new Set(scopes),
									tokenId: "token",
									tokenKind: "agent",
									expiresAt: null,
								}),
							),
						),
					),
					Layer.merge(HttpServer.layerContext),
				),
			);
			dispose = web.dispose;
			return web.handler;
		},
	};
});

const { PUT } = await import("@/app/api/v1/[...route]/route");

const send = async (body: unknown) => {
	const response = await PUT(
		new Request("http://localhost/api/v1/caps/video/transcript", {
			method: "PUT",
			headers: {
				"content-type": "application/json",
				"idempotency-key": "import-test-key",
				"x-cap-confirmation": "user",
			},
			body: JSON.stringify(body),
		}),
	);
	return { status: response.status, body: await response.json() };
};
const completed = () =>
	writes.some(
		({ sql, params }) =>
			sql.startsWith("update `videos`") && params.includes("COMPLETE"),
	);

beforeEach(() => {
	principalId = "owner";
	scopes = ["caps:read", "caps:write"];
	status = null;
	disabled = false;
	objects = new Map();
	writes = [];
});
afterAll(() => dispose());

describe("importing a transcript through the agent API", () => {
	it.each([null, "ERROR", "SKIPPED", "NO_AUDIO"])(
		"stores the first transcript when the status is %j",
		async (current) => {
			status = current;
			const result = await send({ expectedRevision: null, cues });
			expect(result).toMatchObject({
				status: 200,
				body: {
					id: "video",
					cueCount: 2,
					revision: agentTranscriptRevision(vtt),
				},
			});
			expect(objects.get(transcriptKey)).toBe(vtt);
			expect(completed()).toBe(true);
		},
	);

	it("replaces the file of a failed run", async () => {
		status = "ERROR";
		objects.set(transcriptKey, "WEBVTT\n\nleftover");
		expect((await send({ expectedRevision: null, cues })).status).toBe(200);
		expect(objects.get(transcriptKey)).toBe(vtt);
	});

	it("keeps an existing transcript", async () => {
		status = "COMPLETE";
		const existing = renderAgentVtt([{ startMs: 0, endMs: 1, text: "Kept" }]);
		objects.set(transcriptKey, existing);
		const result = await send({ expectedRevision: null, cues });
		expect(result).toMatchObject({ status: 409, body: { code: "CONFLICT" } });
		expect(objects.get(transcriptKey)).toBe(existing);
		expect(completed()).toBe(false);
	});

	it("does not race a running transcription", async () => {
		status = "PROCESSING";
		const result = await send({ expectedRevision: null, cues });
		expect(result).toMatchObject({ status: 409, body: { code: "CONFLICT" } });
		expect(objects.size).toBe(0);
	});

	it("still needs a revision to replace a transcript", async () => {
		const missing = await send({ expectedRevision: "a".repeat(64), cues });
		expect(missing.status).toBe(403);
		status = "COMPLETE";
		objects.set(transcriptKey, "WEBVTT\n");
		const stale = await send({ expectedRevision: "a".repeat(64), cues });
		expect(stale).toMatchObject({ status: 409, body: { code: "CONFLICT" } });
		expect(objects.get(transcriptKey)).toBe("WEBVTT\n");
	});

	it.each([
		["no cues", []],
		["an empty cue", [{ startMs: 0, endMs: 1, text: " " }]],
		["an end before its start", [{ startMs: 5, endMs: 1, text: "a" }]],
		[
			"cues out of order",
			[
				{ startMs: 5, endMs: 6, text: "a" },
				{ startMs: 1, endMs: 2, text: "b" },
			],
		],
		[
			"a cue that is too long",
			[{ startMs: 0, endMs: 1, text: "a".repeat(10_001) }],
		],
		["fractional times", [{ startMs: 0.5, endMs: 1, text: "a" }]],
	])("refuses %s", async (_name, invalid) => {
		const result = await send({ expectedRevision: null, cues: invalid });
		expect(result.status).toBe(400);
		expect(objects.size).toBe(0);
	});

	it("is only for the owner with write access, and only when transcripts are on", async () => {
		principalId = "viewer";
		expect((await send({ expectedRevision: null, cues })).status).toBe(403);
		principalId = "owner";
		scopes = ["caps:read"];
		expect((await send({ expectedRevision: null, cues })).status).toBe(403);
		scopes = ["caps:read", "caps:write"];
		disabled = true;
		expect(await send({ expectedRevision: null, cues })).toMatchObject({
			status: 403,
			body: { code: "CONTENT_DISABLED" },
		});
		expect(objects.size).toBe(0);
		expect(writes).toEqual([]);
	});
});
