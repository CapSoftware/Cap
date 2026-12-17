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
	findCompletedUpload: async (_userId: string, key: string) =>
		state.saved.get(key) ?? null,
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
	pro: false,
	limited: false,
	saved: new Map<string, { id: string; shareUrl: string }>(),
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
		const key = request.headers.get("idempotency-key");
		if (state.freeAccount && body.durationSeconds === undefined)
			return Response.json(
				{
					code: "FORBIDDEN",
					message: state.forbiddenMessage,
				},
				{ status: 403 },
			);
		if (key)
			state.saved.set(key, {
				id: "video-2",
				shareUrl: "https://cap.so/s/video-2",
			});
		return Response.json({
			id: "video-2",
			shareUrl: "https://cap.so/s/video-2",
			rawFileKey: "owner/video-2/agent-upload.mp4",
			upload: { type: "put", url: state.uploadUrl, headers: {} },
		});
	}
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
			request.on("data", (chunk: Buffer) => {
				state.received += chunk.length;
			});
			request.on("end", () => response.end());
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
		state.pro = false;
		state.limited = false;
		state.saved.clear();
	});

	const run = async (idempotencyKey?: string) => {
		const { importVideoFromUrl } = await import("@/lib/mcp-import");
		return importVideoFromUrl(caller, {
			url: "https://example.com/clip.mp4",
			idempotencyKey,
		});
	};

	it("sends the probed duration and streams the file", async () => {
		state.probes = [12.5];
		expect(await run()).toMatchObject({ id: "video-2", processing: "started" });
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
});
