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
	created: [] as Record<string, unknown>[],
	received: 0,
}));

vi.mock("@/lib/public-https", () => ({
	openPublicHttps: async () => {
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
	});

	const run = async () => {
		const { importVideoFromUrl } = await import("@/lib/mcp-import");
		return importVideoFromUrl(caller, { url: "https://example.com/clip.mp4" });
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

	it("imports without a duration when the probe cannot run", async () => {
		state.probes = [null, null];
		await run();
		expect(state.created[0]?.durationSeconds).toBeUndefined();
		expect(state.received).toBe(video.length);
		state.configured = false;
		state.probeCalls = 0;
		state.created = [];
		await run();
		expect(state.probeCalls).toBe(0);
		expect(state.created[0]?.durationSeconds).toBeUndefined();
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
		state.configured = false;
		state.freeAccount = true;
		state.forbiddenMessage = "Access is not allowed";
		await expect(run()).rejects.toMatchObject({
			code: "FORBIDDEN",
			message: "Access is not allowed",
		});
	});
});
