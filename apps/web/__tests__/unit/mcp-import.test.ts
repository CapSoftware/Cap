import { createServer, type Server } from "node:http";
import { Readable } from "node:stream";
import {
	afterAll,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("@cap/web-backend", () => ({
	withInProcessAgentPrincipal: (request: Request) => request,
}));
vi.mock("@/lib/rate-limit", () => ({
	firewallRequestHeaders: () => new Headers(),
	isRateLimited: async () => state.limited,
	RATE_LIMIT_IDS: { MCP_VIDEO_UPLOAD: "rl_mcp_video_upload" },
}));
vi.mock("@/lib/mcp-upload-guard", () => ({
	accountIsPro: async () => state.pro,
	importLeaseMs: 30,
	readImportRecord: async (_userId: string, key: string) => {
		const record = state.records.get(key);
		return record && record.expiresAt > Date.now() ? record : null;
	},
	startImportRecord: async (
		_userId: string,
		key: string,
		requestHash: string,
	) => {
		const record = state.records.get(key);
		if (record && record.expiresAt > Date.now()) return null;
		const owner = `owner-${key}-${state.owners++}`;
		state.records.set(key, {
			owner,
			requestHash,
			state: "pending",
			response: null,
			expiresAt: Date.now() + 180_000,
		});
		return owner;
	},
	renewImportRecord: async (owner: string, response?: unknown) => {
		for (const [key, record] of state.records)
			if (record.owner === owner && record.state === "pending") {
				state.records.set(key, {
					...record,
					expiresAt: Date.now() + 180_000,
					...(response === undefined ? {} : { response }),
				});
				return true;
			}
		state.leaseLost?.();
		return false;
	},
	finishImportRecord: async (owner: string, response: unknown) => {
		for (const [key, record] of state.records)
			if (record.owner === owner && record.state === "pending") {
				state.records.set(key, { ...record, state: "complete", response });
				return true;
			}
		return false;
	},
	dropImportRecord: async (owner: string) => {
		for (const [key, record] of state.records)
			if (record.owner === owner && record.state === "pending") {
				state.records.delete(key);
				return true;
			}
		return false;
	},
}));
vi.mock("@/lib/mcp-auth", () => ({ mcpIssuer: () => "https://cap.so" }));

const video = Buffer.alloc(4_096, 1);
const state = vi.hoisted(() => ({
	configured: true,
	probes: [] as (number | null)[],
	probeCalls: 0,
	freeAccount: false,
	forbiddenMessage:
		"Free plan uploads require a recording duration of 5 minutes or less. Upgrade to Cap Pro to upload longer recordings.",
	uploadUrl: "",
	opens: 0,
	owners: 0,
	holdPut: null as null | {
		reached: () => void;
		released: Promise<void>;
	},
	leaseLost: null as null | (() => void),
	completes: 0,
	uploadType: "put",
	putHeaders: {} as Record<string, string | string[] | undefined>,
	deleted: [] as string[],
	failPut: false,
	pro: false,
	limited: false,
	records: new Map<
		string,
		{
			owner: string;
			requestHash: string;
			state: "pending" | "complete";
			response: unknown;
			expiresAt: number;
		}
	>(),
	created: [] as Record<string, unknown>[],
	received: 0,
}));

vi.mock("@/lib/public-https", () => ({
	isPublicHttpsUrl: (url: string) => url.startsWith("https://"),
	openPublicHttps: async () => {
		state.opens += 1;
		const response = Readable.from([video]) as Readable & {
			headers: Record<string, string>;
		};
		response.headers = {
			"content-length": String(video.length),
			"content-type": "video/mp4",
		};
		return { response, close: () => undefined };
	},
}));
vi.mock("@/lib/media-client", () => ({
	isMediaServerConfigured: () => state.configured,
	probeVideoViaMediaServer: async () => {
		state.probeCalls += 1;
		const duration = state.probes.shift();
		if (duration === null || duration === undefined)
			throw new Error("Media server unavailable");
		return { duration, width: 640, height: 360, fps: 30 };
	},
}));

const handler = async (request: Request) => {
	const path = new URL(request.url).pathname;
	if (path === "/api/v1/uploads") {
		const body = (await request.json()) as Record<string, unknown>;
		state.created.push(body);
		if (state.freeAccount && body.durationSeconds === undefined)
			return Response.json(
				{
					code: "FORBIDDEN",
					message: state.forbiddenMessage,
				},
				{ status: 403 },
			);
		const key = request.headers.get("idempotency-key") ?? "";
		const id = /^(resume|lease)/.test(key)
			? `video-${key}`
			: `video-${state.created.length + 1}`;
		return Response.json({
			id,
			shareUrl: `https://cap.so/s/${id}`,
			rawFileKey: "owner/video-2/agent-upload.mp4",
			upload: {
				type: state.uploadType,
				url: state.uploadUrl,
				headers: { "Content-Type": "video/mp4" },
			},
		});
	}
	if (request.method === "DELETE") {
		state.deleted.push(path);
		return Response.json({ deleted: true });
	}
	state.completes += 1;
	return Response.json({ id: "video-2", processing: "started" });
};
vi.mock("@/app/api/v1/[...route]/route", () => ({
	GET: handler,
	POST: handler,
	PATCH: handler,
	PUT: handler,
	DELETE: handler,
}));

const caller = {
	userId: "owner",
	email: "owner@example.com",
	activeOrganizationId: "org-1",
	tokenId: "token",
	expiresAt: new Date(Date.now() + 60_000),
	headers: new Headers(),
	scopes: ["caps:read", "caps:upload"],
};

let server: Server;

describe("hosted MCP URL import", () => {
	beforeAll(async () => {
		server = createServer((request, response) => {
			state.putHeaders = request.headers;
			request.on("data", (chunk: Buffer) => {
				state.received += chunk.length;
			});
			request.on("end", async () => {
				const hold = state.holdPut;
				if (hold) {
					hold.reached();
					await hold.released;
				}
				if (state.failPut) {
					state.failPut = false;
					response.statusCode = 500;
				}
				response.end();
			});
		});
		await new Promise<void>((resolve) =>
			server.listen(0, "127.0.0.1", resolve),
		);
		const address = server.address();
		if (!address || typeof address === "string") throw new Error("no port");
		state.uploadUrl = `http://127.0.0.1:${address.port}/upload`;
		const { probeRetryDelayMs } = await import("@/lib/mcp-import");
		probeRetryDelayMs.value = 1;
	});

	afterAll(() => server.close());

	beforeEach(() => {
		state.configured = true;
		state.probes = [];
		state.probeCalls = 0;
		state.freeAccount = false;
		state.forbiddenMessage =
			"Free plan uploads require a recording duration of 5 minutes or less. Upgrade to Cap Pro to upload longer recordings.";
		state.created = [];
		state.received = 0;
		state.opens = 0;
		state.failPut = false;
		state.holdPut = null;
		state.leaseLost = null;
		state.completes = 0;
		state.uploadType = "put";
		state.putHeaders = {};
		state.deleted = [];
		state.pro = false;
		state.limited = false;
		state.records.clear();
	});

	const run = async (
		idempotencyKey?: string,
		url = "https://example.com/clip.mp4",
	) => {
		const { importVideoFromUrl } = await import("@/lib/mcp-import");
		return importVideoFromUrl(caller, { url, idempotencyKey });
	};

	it("sends the probed duration and streams the file", async () => {
		state.probes = [12.5];
		expect(await run()).toMatchObject({
			id: expect.stringMatching(/^video-/),
			processing: "started",
		});
		expect(state.created[0]).toMatchObject({
			durationSeconds: 12.5,
			width: 640,
			contentLength: video.length,
		});
		expect(state.received).toBe(video.length);
		expect(state.probeCalls).toBe(1);
	});

	it("retries a failed probe once", async () => {
		state.probes = [null, 8];
		await run();
		expect(state.probeCalls).toBe(2);
		expect(state.created[0]).toMatchObject({ durationSeconds: 8 });
	});

	it("never fails a paid import because the probe cannot run", async () => {
		state.pro = true;
		state.configured = false;
		await run();
		expect(state.probeCalls).toBe(0);
		expect(state.created[0]?.durationSeconds).toBeUndefined();
		expect(state.received).toBe(video.length);
	});

	it("asks a Free account to try again when the probe keeps failing", async () => {
		state.probes = [null, null];
		await expect(run()).rejects.toMatchObject({ code: "TRY_AGAIN" });
		expect(state.probeCalls).toBe(2);
		expect(state.created).toHaveLength(0);
		expect(state.received).toBe(0);
	});

	it("asks a Free account to try again when the length could not be checked", async () => {
		state.configured = false;
		state.freeAccount = true;
		await expect(run()).rejects.toMatchObject({
			code: "TRY_AGAIN",
			message: expect.stringContaining("Try the import again"),
		});
		expect(state.received).toBe(0);
	});

	it("keeps other refusals as they are", async () => {
		state.pro = true;
		state.freeAccount = true;
		state.forbiddenMessage = "Access is not allowed";
		await expect(run()).rejects.toMatchObject({
			code: "FORBIDDEN",
			message: "Access is not allowed",
		});
	});

	it("replays a reused key without downloading or probing again", async () => {
		state.probes = [12];
		const first = await run("replay-key-1");
		const second = await run("replay-key-1");
		expect(second).toMatchObject({ id: first.id, shareUrl: first.shareUrl });
		expect(state.opens).toBe(1);
		expect(state.probeCalls).toBe(1);
		expect(state.received).toBe(video.length);
	});

	it("finishes a failed import on retry in the same recording", async () => {
		state.probes = [12, 12];
		state.failPut = true;
		await expect(run("resume-key-1")).rejects.toThrow();
		expect(state.records.has("resume-key-1")).toBe(false);
		const retried = await run("resume-key-1");
		expect(retried).toMatchObject({ id: "video-resume-key-1" });
		expect(retried.replayed).toBeUndefined();
		expect(state.records.get("resume-key-1")?.state).toBe("complete");
		const replayed = await run("resume-key-1");
		expect(replayed).toMatchObject({
			id: "video-resume-key-1",
			replayed: true,
		});
		expect(state.opens).toBe(2);
	});

	it("takes over an expired import and resumes the same recording", async () => {
		const { importRequestHash } = await import("@/lib/mcp-import");
		state.probes = [12];
		state.records.set("lease-key-1", {
			owner: "owner-old-1",
			requestHash: importRequestHash("owner", {
				url: "https://example.com/clip.mp4",
				idempotencyKey: "lease-key-1",
			}),
			state: "pending",
			response: { id: "video-lease-key-1" },
			expiresAt: Date.now() - 1,
		});
		const resumed = await run("lease-key-1");
		expect(resumed).toMatchObject({ id: "video-lease-key-1" });
		expect(state.records.get("lease-key-1")?.state).toBe("complete");
		expect(state.received).toBe(video.length);
	});

	it("reports the recording of an import that is still running", async () => {
		const { importRequestHash } = await import("@/lib/mcp-import");
		state.records.set("lease-key-2", {
			owner: "owner-old-2",
			requestHash: importRequestHash("owner", {
				url: "https://example.com/clip.mp4",
				idempotencyKey: "lease-key-2",
			}),
			state: "pending",
			response: { id: "video-lease-key-2" },
			expiresAt: Date.now() + 60_000,
		});
		await expect(run("lease-key-2")).rejects.toMatchObject({
			code: "CONFLICT",
			message: expect.stringContaining("video-lease-key-2"),
		});
		expect(state.opens).toBe(0);
	});

	it("stops an import whose lease a newer attempt took over", async () => {
		state.probes = [12];
		let reached = () => {};
		let release = () => {};
		const putReached = new Promise<void>((resolve) => {
			reached = resolve;
		});
		state.holdPut = {
			reached,
			released: new Promise<void>((resolve) => {
				release = resolve;
			}),
		};
		const lost = new Promise<void>((resolve) => {
			state.leaseLost = resolve;
		});
		const first = run("lease-key-3");
		await putReached;
		const original = state.records.get("lease-key-3");
		if (!original) throw new Error("no record");
		const takeover = {
			...original,
			owner: "owner-newer",
			response: { id: "video-lease-key-3" },
			expiresAt: Date.now() + 180_000,
		};
		state.records.set("lease-key-3", takeover);
		await lost;
		release();
		await expect(first).rejects.toMatchObject({
			code: "CONFLICT",
			message: expect.stringContaining("superseded"),
		});
		expect(state.records.get("lease-key-3")).toEqual(takeover);
		expect(state.completes).toBe(0);
	});

	it("refuses a reused key with a different request before any download", async () => {
		state.probes = [12];
		await run("replay-key-2");
		await expect(
			run("replay-key-2", "https://example.com/other.mp4"),
		).rejects.toMatchObject({ code: "IDEMPOTENCY_CONFLICT" });
		expect(state.opens).toBe(1);
		expect(state.probeCalls).toBe(1);
		expect(state.created).toHaveLength(1);
	});

	it("stops imports past the limit before any download", async () => {
		state.limited = true;
		await expect(run()).rejects.toMatchObject({ code: "RATE_LIMITED" });
		expect(state.opens).toBe(0);
		expect(state.probeCalls).toBe(0);
	});

	it("probes only when the plan needs the length", async () => {
		state.pro = true;
		await run();
		expect(state.probeCalls).toBe(0);
		expect(state.created[0]?.durationSeconds).toBeUndefined();
		expect(state.received).toBe(video.length);
	});

	it("refuses a Free import that cannot be checked before downloading", async () => {
		state.configured = false;
		await expect(run()).rejects.toMatchObject({ code: "TRY_AGAIN" });
		expect(state.opens).toBe(0);
		expect(state.probeCalls).toBe(0);
		expect(state.created).toHaveLength(0);
	});

	it("imports into Google Drive storage with one request", async () => {
		state.probes = [12];
		state.uploadType = "driveResumable";
		const result = await run();
		expect(result).toMatchObject({ processing: "started" });
		expect(state.received).toBe(video.length);
		expect(state.putHeaders["content-length"]).toBe(String(video.length));
		expect(state.putHeaders["content-range"]).toBe(
			`bytes 0-${video.length - 1}/${video.length}`,
		);
		expect(state.completes).toBe(1);
	});

	it("removes the recording when its storage cannot take the file", async () => {
		state.probes = [12];
		state.uploadType = "s3Post";
		await expect(run()).rejects.toMatchObject({ code: "INVALID_REQUEST" });
		expect(state.deleted).toEqual(["/api/v1/caps/video-2"]);
		expect(state.received).toBe(0);
		expect(state.completes).toBe(0);
	});
});
