import { createHash } from "node:crypto";
import mysql, { type Connection } from "mysql2/promise";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@/lib/password-cookie", () => ({
	getVerifiedPasswordHashes: vi.fn(async () => []),
	setVerifiedPasswordCookie: vi.fn(async () => undefined),
}));
vi.mock("workflow/api", () => ({
	start: vi.fn(async () => ({ id: "drive-cache-e2e-workflow" })),
}));

const enabled = process.env.CAP_AGENT_E2E === "1";
const e2e = enabled ? describe.sequential : describe.skip;
const databaseName =
	process.env.CAP_AGENT_DRIVE_E2E_DATABASE ?? "cap_drive_cache_e2e";
const databaseUrl = `mysql://root@127.0.0.1:3306/${databaseName}`;
if (enabled) process.env.DATABASE_URL = databaseUrl;

const webUrl = "http://127.0.0.1";
const ownerToken = `cap_cli_${"C".repeat(43)}`;
const strangerToken = `cap_cli_${"D".repeat(43)}`;
const ownerId = "usr_drv_owner";
const strangerId = "usr_drv_other";
const organizationId = "org_drv_main";
const integrationId = "sti_drv_main";
const videoId = "cap_drv_cached";
const driveFileId = "drive-file-transcript";
const transcriptKey = `${ownerId}/${videoId}/transcription.vtt`;
const vtt = (text: string) =>
	`WEBVTT\n\n1\n00:00:00.000 --> 00:00:01.000\n${text}\n`;

const drive = {
	files: new Map<string, string>(),
	mediaReads: 0,
	sessions: new Map<string, string>(),
	sessionSequence: 0,
};

const driveResponse = async (input: RequestInfo | URL, init?: RequestInit) => {
	const url = new URL(
		typeof input === "string" || input instanceof URL ? input : input.url,
	);
	const method = init?.method ?? "GET";
	if (url.origin === "https://oauth2.googleapis.com")
		return Response.json({ access_token: "drive-access", expires_in: 3600 });
	if (url.origin === "https://upload.drive.test" && method === "PUT") {
		const fileId = drive.sessions.get(url.pathname);
		if (!fileId) return new Response(null, { status: 404 });
		const body = String(init?.body ?? "");
		drive.files.set(fileId, body);
		return Response.json({
			id: fileId,
			size: String(Buffer.byteLength(body)),
			sha256Checksum: createHash("sha256").update(body).digest("hex"),
		});
	}
	const upload = url.pathname.match(/^\/upload\/drive\/v3\/files\/([^/]+)$/);
	if (upload && method === "PATCH") {
		const session = `/session/${++drive.sessionSequence}`;
		drive.sessions.set(session, decodeURIComponent(upload[1] ?? ""));
		return new Response(null, {
			status: 200,
			headers: { Location: `https://upload.drive.test${session}` },
		});
	}
	const media = url.pathname.match(/^\/drive\/v3\/files\/([^/]+)$/);
	if (media && method === "GET" && url.searchParams.get("alt") === "media") {
		const content = drive.files.get(decodeURIComponent(media[1] ?? ""));
		if (content === undefined) return new Response(null, { status: 404 });
		drive.mediaReads += 1;
		return new Response(content, { status: 200 });
	}
	return null;
};

let connection: Connection;
let handlers: Record<
	"GET" | "PUT" | "PATCH",
	(r: Request) => Promise<Response>
>;
let sequence = 0;

const api = async (
	method: "GET" | "PUT" | "PATCH",
	path: string,
	options: { token?: string; body?: unknown; text?: string } = {},
) => {
	const headers = new Headers({
		Authorization: `Bearer ${options.token ?? ownerToken}`,
	});
	let body: string | undefined;
	if (method !== "GET") {
		headers.set("Idempotency-Key", `drive-cache-e2e-${++sequence}`);
		headers.set("X-Cap-Confirmation", "user");
	}
	if (options.text !== undefined) {
		headers.set("Content-Type", "text/plain");
		body = options.text;
	} else if (options.body !== undefined) {
		headers.set("Content-Type", "application/json");
		body = JSON.stringify(options.body);
	}
	const response = await handlers[method](
		new Request(`${webUrl}/api/v1${path}`, { method, headers, body }),
	);
	const text = await response.text();
	return {
		status: response.status,
		text,
		json: text.startsWith("{")
			? (JSON.parse(text) as Record<string, unknown>)
			: null,
	};
};

const readTranscript = (token?: string) =>
	api("GET", `/caps/${videoId}/transcript?format=json`, { token });

const cueText = (result: Awaited<ReturnType<typeof readTranscript>>) =>
	(result.json?.cues as Array<{ text: string }> | undefined)?.map(
		(cue) => cue.text,
	);

const seed = async () => {
	const { encrypt } = await import("@cap/database/crypto");
	const { getObjectKeyHash } = await import(
		"../../../../packages/web-backend/src/Storage/StorageRepo"
	);
	const initial = vtt("Original Drive transcript");
	drive.files.set(driveFileId, initial);
	const [tables] = await connection.query("SHOW TABLES");
	await connection.query("SET FOREIGN_KEY_CHECKS = 0");
	for (const row of tables as Record<string, unknown>[])
		await connection.query(
			`TRUNCATE TABLE \`${String(Object.values(row)[0])}\``,
		);
	await connection.query("SET FOREIGN_KEY_CHECKS = 1");
	await connection.execute(
		`INSERT INTO users (id, name, email, activeOrganizationId, defaultOrgId, stripeSubscriptionStatus)
		 VALUES (?, ?, ?, ?, ?, ?), (?, ?, ?, ?, ?, ?)`,
		[
			ownerId,
			"Drive Owner",
			"drive-owner@cap.local",
			organizationId,
			organizationId,
			"active",
			strangerId,
			"Drive Stranger",
			"drive-stranger@cap.local",
			null,
			null,
			null,
		],
	);
	await connection.execute(
		"INSERT INTO organizations (id, name, ownerId) VALUES (?, ?, ?)",
		[organizationId, "Drive Organization", ownerId],
	);
	await connection.execute(
		`INSERT INTO organization_members (id, userId, organizationId, role, hasProSeat)
		 VALUES (?, ?, ?, ?, ?)`,
		["mem_drv_owner", ownerId, organizationId, "owner", true],
	);
	await connection.execute(
		`INSERT INTO storage_integrations
			(id, ownerId, organizationId, provider, displayName, status, active, encryptedConfig)
		 VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
		[
			integrationId,
			ownerId,
			organizationId,
			"googleDrive",
			"Drive",
			"active",
			true,
			await encrypt(
				JSON.stringify({ refreshToken: "refresh", folderId: "root-folder" }),
			),
		],
	);
	await connection.execute(
		`INSERT INTO videos
			(id, ownerId, orgId, name, duration, metadata, public, transcriptionStatus, source, storageIntegrationId, createdAt, updatedAt)
		 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NOW(), NOW())`,
		[
			videoId,
			ownerId,
			organizationId,
			"Drive Cap",
			1,
			JSON.stringify({}),
			false,
			"COMPLETE",
			JSON.stringify({ type: "webMP4" }),
			integrationId,
		],
	);
	await connection.execute(
		`INSERT INTO storage_objects
			(id, integrationId, ownerId, videoId, objectKey, objectKeyHash, providerObjectId, uploadSessionUrl, uploadStatus, contentType, contentLength)
		 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
		[
			"sto_drv_vtt",
			integrationId,
			ownerId,
			videoId,
			transcriptKey,
			getObjectKeyHash(transcriptKey),
			driveFileId,
			await encrypt("https://upload.drive.test/session/seed"),
			"complete",
			"text/vtt",
			Buffer.byteLength(initial),
		],
	);
	await connection.execute(
		`INSERT INTO agent_api_keys (id, userId, tokenHash, name, scopes, expiresAt)
		 VALUES (?, ?, ?, ?, ?, DATE_ADD(NOW(), INTERVAL 1 DAY)),
			(?, ?, ?, ?, ?, DATE_ADD(NOW(), INTERVAL 1 DAY))`,
		[
			"key_drv_owner",
			ownerId,
			createHash("sha256").update(ownerToken).digest("hex"),
			"Drive owner",
			JSON.stringify(["caps:read", "caps:write"]),
			"key_drv_other",
			strangerId,
			createHash("sha256").update(strangerToken).digest("hex"),
			"Drive stranger",
			JSON.stringify(["caps:read", "caps:write"]),
		],
	);
};

e2e("Drive transcript cache through the real agent API", () => {
	beforeAll(async () => {
		Object.assign(process.env, {
			DATABASE_URL: databaseUrl,
			DATABASE_ENCRYPTION_KEY: "22".repeat(32),
			NEXTAUTH_SECRET: "synthetic-drive-cache-secret-that-is-long-enough",
			NEXTAUTH_URL: webUrl,
			WEB_URL: webUrl,
			NEXT_PUBLIC_WEB_URL: webUrl,
			NEXT_PUBLIC_IS_CAP: "false",
			NODE_ENV: "test",
			GOOGLE_CLIENT_ID: "drive-client",
			GOOGLE_CLIENT_SECRET: "drive-secret",
			CAP_AWS_BUCKET: "capso",
			CAP_AWS_REGION: "us-east-1",
			CAP_AWS_ACCESS_KEY: "capS3root",
			CAP_AWS_SECRET_KEY: "capS3root",
			CAP_AWS_ENDPOINT: "http://127.0.0.1:9000",
		});
		const realFetch = globalThis.fetch;
		vi.stubGlobal(
			"fetch",
			async (input: RequestInfo | URL, init?: RequestInit) =>
				(await driveResponse(input, init)) ?? realFetch(input, init),
		);
		connection = await mysql.createConnection({
			host: "127.0.0.1",
			port: 3306,
			user: "root",
			database: databaseName,
		});
		await seed();
		const route = await import("@/app/api/v1/[...route]/route");
		handlers = { GET: route.GET, PUT: route.PUT, PATCH: route.PATCH };
	});

	afterAll(async () => {
		vi.unstubAllGlobals();
		if (connection) await connection.end();
	});

	it("reads Drive once and serves the same transcript from the cache", async () => {
		const first = await readTranscript();
		expect(first.status, first.text).toBe(200);
		expect(cueText(first)).toEqual(["Original Drive transcript"]);
		expect(drive.mediaReads).toBe(1);

		const second = await readTranscript();
		expect(second.json).toEqual({
			...first.json,
			requestId: second.json?.requestId,
		});
		const context = await api("GET", `/caps/${videoId}/context`);
		expect(context.status, context.text).toBe(200);
		expect(
			(context.json?.transcript as { text: string } | undefined)?.text,
		).toContain("Original Drive transcript");
		expect(drive.mediaReads).toBe(1);
	});

	it("still refuses a user without access while the bytes are cached", async () => {
		const privateRead = await readTranscript(strangerToken);
		expect(privateRead.status).toBe(403);
		expect(privateRead.json?.code).toBe("FORBIDDEN");
		expect(privateRead.text).not.toContain("Original Drive transcript");

		const password = await api("PUT", `/caps/${videoId}/password`, {
			text: "drive-cache-password",
		});
		expect(password.status, password.text).toBe(200);
		const visibility = await api("PATCH", `/caps/${videoId}`, {
			body: { public: true },
		});
		expect(visibility.status, visibility.text).toBe(200);
		const locked = await readTranscript(strangerToken);
		expect(locked.status).toBe(403);
		expect(locked.json?.code).toBe("PASSWORD_REQUIRED");
		expect(locked.text).not.toContain("Original Drive transcript");

		const lockedContext = await api("GET", `/caps/${videoId}/context`, {
			token: strangerToken,
		});
		expect(lockedContext.status).toBe(403);
		expect(lockedContext.text).not.toContain("Original Drive transcript");
		expect(drive.mediaReads).toBe(1);

		const cleared = await api("PUT", `/caps/${videoId}/password`, {
			text: "",
		});
		expect(cleared.status, cleared.text).toBe(200);
		const hidden = await api("PATCH", `/caps/${videoId}`, {
			body: { public: false },
		});
		expect(hidden.status, hidden.text).toBe(200);
	});

	it("returns an edit made with replaceTranscript on the next read", async () => {
		const current = await readTranscript();
		const replaced = await api("PUT", `/caps/${videoId}/transcript`, {
			body: {
				expectedRevision: current.json?.revision,
				cues: [{ startMs: 0, endMs: 1000, text: "Edited by an agent" }],
			},
		});
		expect(replaced.status, replaced.text).toBe(200);
		const reads = drive.mediaReads;

		const after = await readTranscript();
		expect(cueText(after)).toEqual(["Edited by an agent"]);
		expect(after.json?.revision).toBe(replaced.json?.revision);
		expect(drive.mediaReads).toBe(reads + 1);
	});

	it("returns a reprocessed transcript written by another runtime", async () => {
		const [{ Storage }, { Video }, { Option }, { runPromise }] =
			await Promise.all([
				import("@cap/web-backend"),
				import("@cap/web-domain"),
				import("effect"),
				import("@/lib/server"),
			]);
		await readTranscript();
		const reads = drive.mediaReads;
		const video = new Video.Video({
			id: Video.VideoId.make(videoId),
			ownerId: ownerId as never,
			orgId: organizationId as never,
			name: "Drive Cap",
			public: false,
			source: { type: "webMP4" },
			metadata: Option.none(),
			bucketId: Option.none(),
			storageIntegrationId: Option.some(integrationId as never),
			folderId: Option.none(),
			transcriptionStatus: Option.some("COMPLETE"),
			width: Option.none(),
			height: Option.none(),
			duration: Option.none(),
			createdAt: new Date(),
			updatedAt: new Date(),
		});
		const [bucket] = await runPromise(Storage.getAccessForVideo(video));
		await runPromise(
			bucket.putObject(transcriptKey, vtt("Reprocessed transcript"), {
				contentType: "text/vtt",
			}),
		);

		const after = await readTranscript();
		expect(cueText(after)).toEqual(["Reprocessed transcript"]);
		expect(drive.mediaReads).toBe(reads + 1);
	});

	it("checks a replacement against Drive, not the cached text", async () => {
		const cached = await readTranscript();
		expect(cueText(cached)).toEqual(["Reprocessed transcript"]);
		drive.files.set(driveFileId, vtt("Edited directly in Drive"));

		const replaced = await api("PUT", `/caps/${videoId}/transcript`, {
			body: {
				expectedRevision: cached.json?.revision,
				cues: [{ startMs: 0, endMs: 1000, text: "Agent overwrite" }],
			},
		});
		expect(replaced.status, replaced.text).toBe(409);
		expect(replaced.json?.code).toBe("CONFLICT");
		expect(drive.files.get(driveFileId)).toBe(vtt("Edited directly in Drive"));
	});
});
